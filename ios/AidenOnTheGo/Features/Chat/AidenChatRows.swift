import SwiftUI
import UIKit

/// One settled transcript row: the ID its view is keyed by, and where its
/// message sits in the chat.
struct AidenTranscriptRowIdentity: Identifiable, Equatable {
    let id: String
    let index: Int

    /// Rows keyed by `renderIDs[message.id] ?? message.id`. A render ID that
    /// another message already uses is ignored, so row IDs stay unique.
    static func rows(for messages: [AidenChatMessage], renderIDs: [String: String]) -> [Self] {
        guard !renderIDs.isEmpty else {
            return messages.indices.map { Self(id: messages[$0].id, index: $0) }
        }
        var used = Set(messages.map(\.id))
        return messages.indices.map { index in
            let messageID = messages[index].id
            guard let alias = renderIDs[messageID], alias != messageID, !used.contains(alias) else {
                return Self(id: messageID, index: index)
            }
            used.insert(alias)
            return Self(id: alias, index: index)
        }
    }
}

struct AidenSettledMessageRows: View, Equatable {
    let model: AidenChatViewModel
    let chat: AidenChat
    /// Monotonic revision from `AidenChatViewModel.messagesRevision` so
    /// equality skips O(N) `chat.messages` diffing during streaming.
    var messagesRevision: UInt64 = 0
    let presentationStyle: AidenChatPresentationStyle
    /// Value snapshots of the Read Aloud state the rows render, so a playback
    /// change re-evaluates the rows even though `model` compares equal.
    let readAloudCandidateID: String?
    let readAloudActiveID: String?
    /// `AidenMessageFooterReveal.shownID`: the one message whose footer a tap
    /// has shown.
    var revealedFooterID: String? = nil
    /// A tap on a message, and a tap on its shown footer.
    /// Closure identity is excluded from equality like the stable `model`.
    var onTapMessage: ((String) -> Void)? = nil
    var onTouchFooter: (() -> Void)? = nil
    /// `AidenChatViewModel.messageRenderIDs`: rows keep the identity they
    /// were first drawn with when the Mac assigns a message its ID.
    var renderIDs: [String: String] = [:]
    /// Generations whose settled image plays the arrival reveal.
    var imageArrivalRevealIDs: Set<String> = []
    /// Recently sent user row IDs and image attachment IDs playing send arrival.
    var sentArrivalIDs: Set<String> = []
    var onSendArrivalCompleted: ((String) -> Void)? = nil
    /// ID of the newest assistant message when the chat is idle, eligible for
    /// inline failure/interrupted recovery actions.
    var newestIdleAssistantID: String? = nil
    var onTryAgain: (() -> Void)? = nil
    var onSwitchModel: (() -> Void)? = nil
    /// Explicit workspace file jump handler (`read_file` and written files).
    var onOpenFile: ((URL) -> Void)? = nil
    var appControlsAvailable = false
    var appControlsCanRespond = false
    /// Quotes a selection into the composer; nil while the chat is read-only.
    /// Closure identity is excluded from equality like the stable `model`.
    var onAskAbout: ((String) -> Void)? = nil
    /// Nil hides every fork action (no `chat-fork-v1`, read-only, or busy).
    var forkAvailability: AidenChatForkAvailability? = nil
    var onFork: ((String, AidenChatForkMenuAction) -> Void)? = nil
    /// Value snapshots for the fork summary card's actions.
    var canSettleForkSummary = false
    var isSettlingForkSummary = false
    /// The Mac announces `chat-visual-viewer-v1` (revision 35).
    var visualViewerAvailable = false
    /// Adds a follow-up confirmed in the visual viewer to the composer.
    var onVisualPrompt: ((String) -> Void)? = nil
    /// The Mac announces `chat-browser-recordings-v1` (revision 46).
    var browserRecordingsAvailable = false
    /// Review and Commit for the files the latest run edited, in a workspace
    /// chat with a folder; nil hides the card. Compared by what it offers.
    var runChangesActions: AidenRunChangesActions? = nil
    /// Hears where each row is, by row ID, in the content's space
    /// (`AidenTranscriptRowSpace`), and
    /// nil when it leaves, so the chat can keep the reader's place
    /// (`AidenReadingPlace`). Each row reports for itself: the rows sit inside
    /// this equatable view, which a scroll view's own target tracking doesn't
    /// see into. Excluded from equality.
    var onRowFrame: ((String, CGRect?) -> Void)? = nil

    static func == (lhs: Self, rhs: Self) -> Bool {
        (lhs.runChangesActions == nil) == (rhs.runChangesActions == nil) &&
        (lhs.onAskAbout == nil) == (rhs.onAskAbout == nil) &&
        lhs.visualViewerAvailable == rhs.visualViewerAvailable &&
        lhs.browserRecordingsAvailable == rhs.browserRecordingsAvailable &&
        (lhs.onVisualPrompt == nil) == (rhs.onVisualPrompt == nil) &&
        (lhs.onFork == nil) == (rhs.onFork == nil) &&
        lhs.forkAvailability == rhs.forkAvailability &&
        lhs.canSettleForkSummary == rhs.canSettleForkSummary &&
        lhs.isSettlingForkSummary == rhs.isSettlingForkSummary &&
        // O(1) revision check avoids deep `chat.messages` diffing per streaming token.
        lhs.messagesRevision == rhs.messagesRevision &&
        lhs.chat.id == rhs.chat.id &&
        lhs.chat.forkedFrom?.summary == rhs.chat.forkedFrom?.summary &&
        lhs.presentationStyle == rhs.presentationStyle &&
        lhs.readAloudCandidateID == rhs.readAloudCandidateID &&
        lhs.readAloudActiveID == rhs.readAloudActiveID &&
        lhs.revealedFooterID == rhs.revealedFooterID &&
        (lhs.onTapMessage == nil) == (rhs.onTapMessage == nil) &&
        lhs.renderIDs == rhs.renderIDs &&
        lhs.imageArrivalRevealIDs == rhs.imageArrivalRevealIDs &&
        lhs.sentArrivalIDs == rhs.sentArrivalIDs &&
        lhs.newestIdleAssistantID == rhs.newestIdleAssistantID &&
        (lhs.onTryAgain == nil) == (rhs.onTryAgain == nil) &&
        (lhs.onSwitchModel == nil) == (rhs.onSwitchModel == nil) &&
        (lhs.onOpenFile == nil) == (rhs.onOpenFile == nil) &&
        lhs.appControlsAvailable == rhs.appControlsAvailable &&
        lhs.appControlsCanRespond == rhs.appControlsCanRespond
    }

    var body: some View {
        let forkActions = forkAvailability.map {
            AidenChatForkEligibility.actions(for: chat.messages, supportsSummary: $0.supportsSummary)
        } ?? [:]
        let forkSummary = chat.forkedFrom?.summary
        let runChanges = runChangesActions == nil || presentationStyle == .botMessages
            ? nil : AidenRunChanges.latest(in: chat.messages)
        let dividers: [AidenTranscriptDayDividerPolicy.Divider?] = chat.messages.indices.map { index in
            let previousDate = index > 0 ? chat.messages[index - 1].createdAt : nil
            return AidenTranscriptDayDividerPolicy.divider(
                for: chat.messages[index].createdAt,
                after: previousDate
            )
        }
        let cornerMembers: [AidenUserBubbleCorners.Member?] = chat.messages.indices.map { index in
            let message = chat.messages[index]
            guard message.role == .user else { return nil }
            guard !message.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
            let hasAttachments = !AidenChatVisualPresentation.stripAttachments(for: message).isEmpty
            return AidenUserBubbleCorners.Member(
                isQueued: false,
                hasAttachmentsAbove: dividers[index] != nil,
                endsRun: hasAttachments || message.isByVoice
            )
        }
        let cornerPlan = AidenUserBubbleCorners.plan(cornerMembers)

        ForEach(AidenTranscriptRowIdentity.rows(for: chat.messages, renderIDs: renderIDs)) { row in
            let index = row.index
            let message = chat.messages[index]
            let divider = dividers[index]
            let corners = cornerPlan[index] ?? .single
            VStack(alignment: .leading, spacing: 0) {
                if let divider {
                    AidenTranscriptDayDivider(divider: divider)
                        .padding(.top, index == 0 ? 0 : AidenSpacing.xl)
                        .padding(.bottom, AidenSpacing.m)
                }
                messageRow(
                    message,
                    rowID: row.id,
                    at: index,
                    hasDividerAbove: divider != nil,
                    bubbleCorners: corners,
                    forkActions: forkActions[message.id] ?? [],
                    runChanges: runChanges?.messageId == message.id ? runChanges?.changes : nil
                )
            }
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .named(AidenTranscriptRowSpace.name)) } action: {
                onRowFrame?(row.id, $0)
            }
            .onDisappear { onRowFrame?(row.id, nil) }
            // The summary sits in model context right after the last copied message.
            if let forkSummary, forkSummary.afterMessageId == message.id {
                forkSummaryCard(forkSummary)
                    .padding(.top, AidenSpacing.l)
            }
        }
    }

    private func forkSummaryCard(_ summary: AidenChatForkSummary) -> some View {
        AidenForkSummaryCard(
            summary: summary,
            isBusy: isSettlingForkSummary,
            onCancel: canSettleForkSummary ? { Task { await model.cancelForkSummary() } } : nil,
            onRetry: canSettleForkSummary ? { Task { await model.retryForkSummary() } } : nil,
            onSkip: canSettleForkSummary ? { Task { await model.skipForkSummary() } } : nil
        )
    }

    private func messageRow(
        _ message: AidenChatMessage,
        rowID: String,
        at index: Int,
        hasDividerAbove: Bool,
        bubbleCorners: AidenUserBubbleCorners,
        forkActions: [AidenChatForkMenuAction],
        runChanges: AidenRunChanges?
    ) -> some View {
        let previous = index > 0 ? chat.messages[index - 1] : nil
        let isBotMessage = presentationStyle == .botMessages
        let topPadding: CGFloat = if hasDividerAbove || index == 0 {
            0
        } else if isBotMessage {
            aidenMessagesJoin(previous, message) ? 3 : 12
        } else {
            bubbleCorners.joinsAbove ? AidenUserBubbleCorners.stackSpacing : AidenSpacing.xxl
        }
        let next = index + 1 < chat.messages.count ? chat.messages[index + 1] : nil
        // Bot bubbles join into clusters; only the cluster's last bubble
        // carries the footer so the Messages rhythm stays compact.
        let showsFooter = !isBotMessage || next.map { !aidenMessagesJoin(message, $0) } ?? true
        let revealGenerationID = message.timeline.map(\.generationId).flatMap {
            imageArrivalRevealIDs.contains($0) ? $0 : nil
        }
        let revealAttachmentID = revealGenerationID.flatMap { _ in
            AidenImageGenerationPlaceholderState.arrivalRevealAttachmentID(in: message)
        }
        let isSentRow = message.role == .user && sentArrivalIDs.contains(rowID)
        let rowImageArrivalIDs: Set<String> = message.role == .user && !sentArrivalIDs.isEmpty
            ? Set((message.attachments ?? []).map(\.id)).intersection(sentArrivalIDs)
            : []

        return AidenMessageView(
            message: message,
            presentationStyle: presentationStyle,
            loadAttachmentImage: { attachment in
                await model.attachmentImageData(for: attachment)
            },
            readAloudAction: readAloudCandidateID == message.id ? { model.toggleReadAloud(message.id) } : nil,
            readAloudActive: readAloudActiveID == message.id,
            showsFooter: showsFooter,
            footerRevealed: revealedFooterID == message.id,
            bubbleCorners: bubbleCorners,
            isSentArrival: isSentRow,
            onSendArrivalCompleted: isSentRow ? { onSendArrivalCompleted?(rowID) } : nil,
            sentImageArrivalIDs: rowImageArrivalIDs,
            onSentImageArrivalCompleted: rowImageArrivalIDs.isEmpty ? nil : onSendArrivalCompleted,
            isNewestIdleAssistant: newestIdleAssistantID == message.id,
            onTryAgain: newestIdleAssistantID == message.id ? onTryAgain : nil,
            onSwitchModel: newestIdleAssistantID == message.id ? onSwitchModel : nil,
            onOpenFile: onOpenFile,
            runChanges: runChanges,
            runChangesActions: runChanges == nil ? nil : runChangesActions,
            onTapMessage: onTapMessage.map { handler in { handler(message.id) } },
            onTouchFooter: onTouchFooter,
            onAskAbout: onAskAbout,
            forkActions: onFork == nil ? [] : forkActions,
            onFork: onFork.map { handler in { (action: AidenChatForkMenuAction) in handler(message.id, action) } },
            imageArrivalRevealAttachmentID: revealAttachmentID,
            onImageArrivalRevealed: revealGenerationID.map { generationID in
                { model.finishImageArrivalReveal(generationID: generationID) }
            },
            appControlsAvailable: appControlsAvailable,
            appControlsCanRespond: appControlsCanRespond,
            appControlsCache: model.appControlsCache,
            loadAppControls: { try await model.loadAppControls($0) },
            applyAppControl: { try await model.applyAppControl($0, operation: $1) },
            appProposalsCache: model.appProposalsCache,
            loadAppProposal: { try await model.loadAppProposal($0) },
            respondAppProposal: { try await model.respondAppProposal($0, decision: $1) },
            loadVisualDocument: visualViewerAvailable
                ? { (visualID: String, appearance: AidenVisualViewerAppearance) async -> AidenVisualDocumentLoad in
                    await model.visualDocument(visualId: visualID, appearance: appearance)
                }
                : nil,
            onVisualPrompt: onVisualPrompt,
            loadBrowserRecording: browserRecordingsAvailable
                ? { (recording: AidenBrowserRecordingRecap) async -> AidenBrowserRecordingLoad in
                    await model.browserRecording(recording)
                }
                : nil
        )
        .equatable()
        .padding(.top, topPadding)
    }
}

struct AidenMessageView: View, Equatable {
    @Environment(\.aidenPalette) private var palette
    let message: AidenChatMessage
    let presentationStyle: AidenChatPresentationStyle
    let loadAttachmentImage: (AidenMessageAttachment) async -> Data?
    var readAloudAction: (() -> Void)? = nil
    var readAloudActive = false
    /// The message can carry a footer: every message, or a Bot cluster's last bubble.
    var showsFooter = true
    /// A tap has shown this message's footer (`AidenMessageFooterReveal`).
    /// Footers stay hidden otherwise, except while the reply reads aloud.
    var footerRevealed = false
    /// Grouped trailing corners for consecutive user message bubbles.
    var bubbleCorners: AidenUserBubbleCorners = .single
    /// Plays composer-to-transcript send arrival on freshly sent user messages.
    var isSentArrival = false
    var onSendArrivalCompleted: (() -> Void)? = nil
    /// Freshly sent user photo IDs that play `aidenSentImageArrival`.
    var sentImageArrivalIDs: Set<String> = []
    var onSentImageArrivalCompleted: ((String) -> Void)? = nil
    /// True only for the newest assistant reply while the chat is idle.
    var isNewestIdleAssistant = false
    var onTryAgain: (() -> Void)? = nil
    var onSwitchModel: (() -> Void)? = nil
    /// Opens workspace file links from chronological transcripts and activity feeds.
    var onOpenFile: ((URL) -> Void)? = nil
    /// The files this reply's run edited; the card sits between the reply and
    /// its footer, so a revealed footer stays the row's last line.
    var runChanges: AidenRunChanges? = nil
    var runChangesActions: AidenRunChangesActions? = nil
    var onTapMessage: (() -> Void)? = nil
    var onTouchFooter: (() -> Void)? = nil
    var onAskAbout: ((String) -> Void)? = nil
    var forkActions: [AidenChatForkMenuAction] = []
    var onFork: ((AidenChatForkMenuAction) -> Void)? = nil
    /// The generated image that plays the one-shot arrival reveal, if any.
    var imageArrivalRevealAttachmentID: String? = nil
    var onImageArrivalRevealed: (() -> Void)? = nil
    var appControlsAvailable = false
    var appControlsCanRespond = false
    var appControlsCache: AidenAppControlCache? = nil
    var loadAppControls: ((AidenAppControlPanel) async throws -> AidenAppControlSnapshot)? = nil
    var applyAppControl: ((AidenAppControlPanel, AidenAppControlOperation) async throws -> AidenAppControlReceipt)? = nil
    var appProposalsCache: AidenAppProposalCache? = nil
    var loadAppProposal: ((AidenAppProposalRef) async throws -> AidenAppProposalView)? = nil
    var respondAppProposal: ((AidenAppProposalRef, AidenAppProposalDecision) async throws -> AidenAppProposalView)? = nil
    /// Present while the Mac announces `chat-visual-viewer-v1` (revision 35).
    var loadVisualDocument: ((String, AidenVisualViewerAppearance) async -> AidenVisualDocumentLoad)? = nil
    var onVisualPrompt: ((String) -> Void)? = nil
    /// Present while the Mac announces `chat-browser-recordings-v1` (revision 46).
    var loadBrowserRecording: ((AidenBrowserRecordingRecap) async -> AidenBrowserRecordingLoad)? = nil
    @State private var selectTextRequest: AidenSelectTextRequest?
    @State private var isReplyCopied = false
    @State private var replyCopyResetTask: Task<Void, Never>?

    static func == (lhs: Self, rhs: Self) -> Bool {
        // The loader closure captures the stable view-model; identity churn on
        // it must not force settled rows to re-render on every streamed token.
        // The Read Aloud and Ask actions are compared by presence for the same reason.
        lhs.message == rhs.message && lhs.presentationStyle == rhs.presentationStyle &&
            (lhs.readAloudAction == nil) == (rhs.readAloudAction == nil) &&
            lhs.readAloudActive == rhs.readAloudActive &&
            lhs.showsFooter == rhs.showsFooter &&
            lhs.footerRevealed == rhs.footerRevealed &&
            lhs.bubbleCorners == rhs.bubbleCorners &&
            lhs.isSentArrival == rhs.isSentArrival &&
            lhs.sentImageArrivalIDs == rhs.sentImageArrivalIDs &&
            lhs.isNewestIdleAssistant == rhs.isNewestIdleAssistant &&
            (lhs.onTryAgain == nil) == (rhs.onTryAgain == nil) &&
            (lhs.onSwitchModel == nil) == (rhs.onSwitchModel == nil) &&
            (lhs.onOpenFile == nil) == (rhs.onOpenFile == nil) &&
            lhs.runChanges == rhs.runChanges &&
            (lhs.runChangesActions == nil) == (rhs.runChangesActions == nil) &&
            (lhs.onTapMessage == nil) == (rhs.onTapMessage == nil) &&
            (lhs.onAskAbout == nil) == (rhs.onAskAbout == nil) &&
            lhs.forkActions == rhs.forkActions &&
            (lhs.onFork == nil) == (rhs.onFork == nil) &&
            lhs.imageArrivalRevealAttachmentID == rhs.imageArrivalRevealAttachmentID &&
            lhs.appControlsAvailable == rhs.appControlsAvailable &&
            lhs.appControlsCanRespond == rhs.appControlsCanRespond &&
            lhs.appControlsCache === rhs.appControlsCache &&
            lhs.appProposalsCache === rhs.appProposalsCache &&
            (lhs.loadAppProposal == nil) == (rhs.loadAppProposal == nil) &&
            (lhs.respondAppProposal == nil) == (rhs.respondAppProposal == nil) &&
            (lhs.loadVisualDocument == nil) == (rhs.loadVisualDocument == nil) &&
            (lhs.onVisualPrompt == nil) == (rhs.onVisualPrompt == nil) &&
            (lhs.loadBrowserRecording == nil) == (rhs.loadBrowserRecording == nil)
    }

    private var selectableText: String {
        AidenSelectionQuote.selectableText(for: message, visibleText: visibleText)
    }

    private var botReply: AidenBotReplyProjection? {
        guard presentationStyle == .botMessages, message.role == .assistant else { return nil }
        return AidenBotReplyProjection.resolve(
            text: message.text,
            timeline: message.timeline,
            isActive: false
        )
    }

    private var visibleText: String {
        botReply?.finalText ?? message.text
    }

    var body: some View {
        VStack(alignment: message.role == .user ? .trailing : .leading, spacing: 2) {
            messageBody
            if message.isByVoice {
                AidenVoiceInputLabel()
            }
            if let runChanges, let runChangesActions {
                AidenRunChangesCard(
                    files: runChanges.files,
                    onReview: runChangesActions.onReview
                )
                .accessibilityIdentifier("aiden.run.changes")
                .padding(.top, 6)
                .transition(.opacity)
            }
            if message.role == .assistant,
               showsFooter,
               let copyText = AidenMessageActionContent.copyText(for: message, presentationStyle: presentationStyle) {
                AidenReplyCopyGlyph(copied: isReplyCopied) {
                    copyReply(copyText)
                }
                .padding(.leading, -10)
            }
            if showsFooter, footerRevealed || readAloudActive {
                AidenMessageFooter(
                    message: message,
                    copyText: AidenMessageActionContent.copyText(for: message, presentationStyle: presentationStyle),
                    readAloudAction: readAloudAction,
                    readAloudActive: readAloudActive,
                    showsWorkedFor: !foldsRun,
                    onTouch: { onTouchFooter?() }
                )
                .transition(.opacity)
            }
        }
        .onDisappear {
            replyCopyResetTask?.cancel()
            replyCopyResetTask = nil
            isReplyCopied = false
        }
        .sheet(item: $selectTextRequest) { request in
            AidenSelectTextSheet(text: request.text, onAskAbout: onAskAbout)
        }
    }

    private func copyReply(_ text: String) {
        UIPasteboard.general.string = text
        replyCopyResetTask?.cancel()
        isReplyCopied = true
        replyCopyResetTask = Task { @MainActor in
            try? await Task.sleep(for: AidenCodeCopyController.confirmationDuration)
            guard !Task.isCancelled else { return }
            isReplyCopied = false
            replyCopyResetTask = nil
        }
    }

    private var messageBody: some View {
        Group {
            if message.role == .user {
                AidenUserBubbleWidthLayout(fraction: presentationStyle == .botMessages ? 0.78 : 0.82) {
                    messageContent
                }
                .aidenUserSendArrival(active: isSentArrival, onComplete: onSendArrivalCompleted)
            } else {
                HStack(alignment: .bottom, spacing: 0) {
                    messageContent
                        .frame(
                            maxWidth: presentationStyle == .botMessages ? 620 : .infinity,
                            alignment: .leading
                        )
                        .layoutPriority(1)
                    if presentationStyle == .botMessages {
                        Spacer(minLength: 72)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity)
        .contextMenu {
            if let copyText = AidenMessageActionContent.copyText(
                for: message,
                presentationStyle: presentationStyle
            ) {
                Button {
                    UIPasteboard.general.string = copyText
                } label: {
                    Label("Copy", systemImage: "doc.on.doc")
                }
                Button {
                    selectTextRequest = AidenSelectTextRequest(text: selectableText)
                } label: {
                    Label("Select Text", systemImage: "selection.pin.in.out")
                }
                if let onAskAbout {
                    Button {
                        onAskAbout(selectableText)
                    } label: {
                        Label("Ask About This", systemImage: "text.bubble")
                    }
                }
            }
            let webLinks = AidenMessageWebLinks.extract(from: visibleText)
            if webLinks.count == 1, let onlyURL = webLinks.first {
                Divider()
                AidenLinkContextMenuItems(url: onlyURL)
            } else if webLinks.count > 1 {
                Divider()
                ForEach(webLinks, id: \.absoluteString) { url in
                    Menu {
                        AidenLinkContextMenuItems(url: url)
                    } label: {
                        Label(url.host ?? url.absoluteString, systemImage: "link")
                    }
                }
            }
            if let onFork, !forkActions.isEmpty {
                Divider()
                ForEach(forkActions, id: \.self) { action in
                    Button {
                        onFork(action)
                    } label: {
                        Label(action.menuTitle, systemImage: action.systemImage)
                    }
                }
            }
        }
        // A tap shows the footer; a drag or a long press never counts.
        .gesture(AidenMessageTap { onTapMessage?() })
        .accessibilityActions {
            ForEach(accessibilityMessageActions, id: \.self) { action in
                Button(action.title(role: message.role)) { perform(action) }
            }
            if let onFork {
                ForEach(forkActions, id: \.self) { action in
                    Button(action.accessibilityTitle) { onFork(action) }
                }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(message.role == .user ? "You" : "Aiden")
        // The footer's time and "Worked for", which VoiceOver hears without the tap.
        .accessibilityValue(showsFooter ? AidenMessageFooterAccessibility.value(for: message, includesWorkedFor: !foldsRun) : "")
    }

    private var accessibilityMessageActions: [AidenMessageAccessibilityAction] {
        AidenMessageAccessibilityAction.actions(
            canCopy: AidenMessageActionContent.copyText(for: message, presentationStyle: presentationStyle) != nil,
            canAskAbout: onAskAbout != nil,
            canReadAloud: readAloudAction != nil,
            readAloudActive: readAloudActive
        )
    }

    private func perform(_ action: AidenMessageAccessibilityAction) {
        switch action {
        case .copy:
            UIPasteboard.general.string = AidenMessageActionContent.copyText(
                for: message,
                presentationStyle: presentationStyle
            )
        case .selectText:
            selectTextRequest = AidenSelectTextRequest(text: selectableText)
        case .askAbout:
            onAskAbout?(selectableText)
        case .readAloud, .stopReadingAloud:
            readAloudAction?()
        }
    }

    /// A committed assistant reply's rows in the order they happened, with each
    /// visual and image beneath the step that made it; nil without a usable timeline.
    private var messageChronologicalRows: [AidenChronologicalRow]? {
        guard message.role == .assistant, presentationStyle != .botMessages else { return nil }
        return AidenChronologicalProjection.rows(
            text: message.text,
            reasoning: message.reasoning ?? "",
            timeline: message.timeline,
            visuals: AidenChatVisualPresentation.rowVisuals(in: message, viewerAvailable: loadVisualDocument != nil),
            images: AidenImageGenerationPlaceholderState.stripImageAttachments(for: message)
        )
    }

    /// The reply's work folds into one line that already says how long it
    /// took, so the footer leaves "Worked for" out.
    private var foldsRun: Bool {
        guard let rows = messageChronologicalRows else { return false }
        return AidenRunFold.make(rows: rows, workedSeconds: nil, scope: "") != nil
    }

    private var messageContent: some View {
        VStack(
            alignment: message.role == .user ? .trailing : .leading,
            spacing: 10
        ) {
            if let rows = messageChronologicalRows {
                AidenChronologicalTranscript(
                    rows: rows,
                    active: false,
                    stoppedStepIDs: message.timeline?.userStoppedStepIDs ?? [],
                    visualContent: { visual in AnyView(visualRow(visual)) },
                    loadRecording: loadBrowserRecording,
                    imageContent: { images in
                        AnyView(AidenMessageImageAttachmentsView(
                            attachments: images,
                            edge: AidenMessageMediaEdge.forRole(message.role),
                            loadData: loadAttachmentImage,
                            revealAttachmentID: imageArrivalRevealAttachmentID,
                            onArrivalRevealed: onImageArrivalRevealed,
                            sentArrivalIDs: sentImageArrivalIDs,
                            onSentArrivalCompleted: onSentImageArrivalCompleted
                        ))
                    },
                    onOpenFile: onOpenFile,
                    groupScope: message.timeline?.generationId ?? message.id,
                    foldsRun: true,
                    workedSeconds: AidenTurnElapsed.completedSeconds(for: message)
                )
            } else {
            if message.role == .assistant, let reasoning = message.reasoning, !reasoning.isEmpty {
                AidenReasoningCard(text: reasoning, label: "Thought", active: false)
            }
            if message.role == .assistant, let timeline = message.timeline {
                let activitySteps = timeline.steps.filter { !$0.isQuestionnaire }
                if !activitySteps.isEmpty {
                    AidenActivityFeed(
                        timeline: timeline,
                        active: false,
                        progressText: botReply?.progressText,
                        showsRunningRowsWhenCollapsed: presentationStyle != .botMessages,
                        steps: activitySteps,
                        onOpenFile: onOpenFile
                    )
                }
                ForEach(AidenAgentActivityPresentation.questionnaireSteps(timeline)) { step in
                    if let recap = step.questionnaire {
                        AidenQuestionnaireRecapView(recap: recap)
                    }
                }
                ForEach(AidenAgentActivityPresentation.extractionSteps(timeline)) { step in
                    if let recap = step.extraction {
                        AidenWebExtractRecapView(recap: recap)
                    }
                }
                ForEach(AidenAgentActivityPresentation.recordingSteps(timeline)) { step in
                    if let recording = step.recording {
                        AidenBrowserRecordingCardView(recording: recording, load: loadBrowserRecording)
                    }
                }
            }
            if !visibleText.isEmpty {
                messageText
            }
            // Without a chronological timeline, visuals follow the reply text.
            if message.role == .assistant {
                ForEach(AidenChatVisualPresentation.rowVisuals(in: message, viewerAvailable: loadVisualDocument != nil)) { visual in
                    visualRow(visual)
                }
            }
            }
            // Snapshots appear once, inline at their visual, never in the strip,
            // and images drawn beneath their step leave it too.
            let attachments = AidenChatVisualPresentation.stripAttachments(for: message)
            if !attachments.isEmpty {
                let imageAttachments = AidenImageGenerationPlaceholderState.stripImageAttachments(for: message)
                let placedImageIDs = messageChronologicalRows.map(AidenChronologicalProjection.placedImageIDs) ?? []
                let trailingImages = imageAttachments.filter { !placedImageIDs.contains($0.id) }
                if !trailingImages.isEmpty {
                    AidenMessageImageAttachmentsView(
                        attachments: trailingImages,
                        edge: AidenMessageMediaEdge.forRole(message.role),
                        loadData: loadAttachmentImage,
                        revealAttachmentID: imageArrivalRevealAttachmentID,
                        onArrivalRevealed: onImageArrivalRevealed,
                        sentArrivalIDs: sentImageArrivalIDs,
                        onSentArrivalCompleted: onSentImageArrivalCompleted
                    )
                }
                let fallbackAttachments = attachments.filter { attachment in
                    !imageAttachments.contains(where: { $0.id == attachment.id })
                }
                ForEach(fallbackAttachments.indices, id: \.self) { index in
                    let attachment = fallbackAttachments[index]
                    Label {
                        VStack(alignment: .leading, spacing: 1) {
                            Text(attachment.name).lineLimit(1)
                            Text(ByteCountFormatter.string(fromByteCount: Int64(attachment.size), countStyle: .file))
                                .foregroundStyle(palette.secondary)
                        }
                    } icon: {
                        Image(systemName: attachment.kind == .image ? "photo.badge.exclamationmark" : "doc.text")
                    }
                    .font(.caption)
                    .padding(AidenMessageContentSurface.usesRaisedBubble(
                        role: message.role,
                        content: .fallbackAttachment
                    ) ? 10 : 0)
                    .background(
                        AidenMessageContentSurface.usesRaisedBubble(
                            role: message.role,
                            content: .fallbackAttachment
                        ) ? palette.raised : Color.clear,
                        in: RoundedRectangle(cornerRadius: 14, style: .continuous)
                    )
                    .accessibilityElement(children: .combine)
                }
            }
            if message.role == .assistant, let panels = message.appPanels {
                ForEach(panels) { panel in
                    AidenNativeAppControlPanel(panel: panel, available: appControlsAvailable, cache: appControlsCache, load: loadAppControls, apply: applyAppControl)
                }
            }
            if message.role == .assistant, let proposals = message.appProposals {
                ForEach(proposals) { proposal in
                    AidenAppProposalCard(proposal: proposal, available: appControlsAvailable, canRespond: appControlsCanRespond, cache: appProposalsCache, load: loadAppProposal, respond: respondAppProposal)
                }
            }
            if message.role == .assistant {
                // A visual's snapshot, or the viewer that opens it, replaces the
                // card for the artifact it shows.
                ForEach(
                    AidenChatVisualPresentation.unviewableHtmlArtifacts(
                        in: message,
                        viewerAvailable: loadVisualDocument != nil
                    ),
                    id: \.id
                ) { artifact in
                    VStack(alignment: .leading, spacing: 4) {
                        Text(artifact.title)
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)
                        Text("Can't view on this device. View in Aiden Agent.")
                            .font(.caption)
                            .foregroundStyle(palette.secondary)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(10)
                    .background(palette.raised, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    .accessibilityElement(children: .combine)
                    .accessibilityLabel("\(artifact.title). Can't view on this device. View in Aiden Agent.")
                }
            }
            if message.role == .assistant, let outcome = message.outcome {
                let recoveryAction = AidenMessageOutcomeRecovery.action(
                    for: outcome,
                    isNewestIdleAssistant: isNewestIdleAssistant,
                    canRetry: onTryAgain != nil,
                    canSwitchModel: onSwitchModel != nil
                )
                AidenMessageOutcomeView(
                    outcome: outcome,
                    recoveryAction: recoveryAction,
                    onTryAgain: onTryAgain,
                    onSwitchModel: onSwitchModel
                )
            }
        }
    }

    private func visualRow(_ visual: AidenChatVisual) -> some View {
        AidenVisualRowView(
            visual: visual,
            snapshot: AidenChatVisualPresentation.snapshotAttachment(for: visual, in: message),
            loadData: loadAttachmentImage,
            loadDocument: loadVisualDocument.map { load in
                { (appearance: AidenVisualViewerAppearance) async -> AidenVisualDocumentLoad in
                    await load(visual.id, appearance)
                }
            },
            onAddToMessage: onVisualPrompt
        )
    }

    private var messageText: some View {
        let usesWorkspaceBubble = AidenMessageContentSurface.usesRaisedBubble(
            role: message.role,
            content: .text
        )
        let usesBotBubble = presentationStyle == .botMessages
        return Group {
            if message.role == .user {
                AidenUserBubbleFoldView(accessibilityText: visibleText) {
                    AidenMessageTextView(role: .user, content: visibleText)
                        .lineSpacing(AidenUserBubbleFold.lineSpacing)
                }
            } else {
                AidenMessageTextView(role: message.role, content: visibleText)
            }
        }
        .foregroundStyle(
            usesBotBubble && message.role == .user
                ? palette.onFillAccent
                : palette.foreground
        )
        .padding(.vertical, usesBotBubble ? 12 : (usesWorkspaceBubble ? 11 : 0))
        .padding(.horizontal, usesBotBubble ? 12 : (usesWorkspaceBubble ? AidenSpacing.l : 0))
        .background {
            if usesBotBubble {
                if message.role == .user {
                    bubbleCorners.shape()
                        .fill(palette.fillAccent)
                } else {
                    AidenBotMessageBubbleShape()
                        .fill(palette.raised)
                }
            } else if usesWorkspaceBubble {
                bubbleCorners.shape()
                    .fill(palette.softFill)
            }
        }
    }
}

struct AidenMessageOutcomePresentation: Equatable {
    let title: String
    let detail: String?
    let isFailure: Bool

    private static let retryableCategories: Set<String> = [
        "network",
        "timeout",
        "service_unavailable",
        "rate_limit",
        "interrupted",
    ]

    static func make(_ outcome: AidenMessageOutcome) -> Self {
        guard outcome.status == .failed else {
            return Self(title: "Response cancelled", detail: nil, isFailure: false)
        }
        let reason: String
        switch outcome.category {
        case "network":
            reason = "Aiden could not reach the model provider."
        case "timeout":
            reason = "The model provider took too long to respond."
        case "service_unavailable":
            reason = "The model provider is temporarily unavailable."
        case "rate_limit":
            reason = "The model provider is receiving too many requests. Try again shortly."
        case "authentication":
            reason = "The model provider rejected its credentials. Check Provider Settings in Aiden Agent on your computer."
        case "quota":
            reason = "The model provider account has no available quota."
        case "invalid_request":
            reason = "The model provider could not accept this request. For a Bot, change its model in Edit Bot; for a Workspace chat, use the composer."
        case "context_window":
            reason = "This conversation is too large for the selected model."
        case "output_limit":
            reason = "The model reached its response limit before it could finish."
        case "interrupted":
            reason = "The response was interrupted before it could finish."
        case "context_management":
            reason = "Aiden could not prepare this conversation for the selected model."
        default:
            reason = "The model provider could not complete this response."
        }
        let detail: String = if let category = outcome.category, retryableCategories.contains(category) {
            "\(reason) Send a message to carry on from here."
        } else {
            reason
        }
        return Self(title: "The reply stopped", detail: detail, isFailure: true)
    }
}

/// One-tap recovery action offered inline on the newest idle assistant message
/// when a run failed or was interrupted.
enum AidenMessageOutcomeRecoveryAction: Equatable, Sendable {
    case tryAgain
    case switchModel

    var buttonTitle: String {
        switch self {
        case .tryAgain: String(localized: "Try again")
        case .switchModel: String(localized: "Switch model")
        }
    }

    var accessibilityIdentifier: String {
        switch self {
        case .tryAgain: "aiden.outcome.tryAgain"
        case .switchModel: "aiden.outcome.switchModel"
        }
    }
}

enum AidenMessageOutcomeRecovery {
    static let retryableCategories: Set<String> = [
        "network",
        "timeout",
        "service_unavailable",
        "rate_limit",
        "interrupted",
        "output_limit",
    ]

    static let switchModelCategories: Set<String> = [
        "quota",
        "authentication",
        "invalid_request",
        "context_window",
        "context_management",
    ]

    static func action(
        for outcome: AidenMessageOutcome,
        isNewestIdleAssistant: Bool,
        canRetry: Bool,
        canSwitchModel: Bool
    ) -> AidenMessageOutcomeRecoveryAction? {
        guard isNewestIdleAssistant, outcome.status == .failed else { return nil }
        if let category = outcome.category {
            if switchModelCategories.contains(category) {
                return canSwitchModel ? .switchModel : nil
            }
            if retryableCategories.contains(category) {
                return canRetry ? .tryAgain : nil
            }
        }
        return canRetry ? .tryAgain : nil
    }

    static func detailsText(for outcome: AidenMessageOutcome) -> String {
        let presentation = AidenMessageOutcomePresentation.make(outcome)
        var lines = [presentation.title]
        if let detail = presentation.detail, !detail.isEmpty {
            lines.append(detail)
        }
        if let category = outcome.category, !category.isEmpty {
            lines.append("Category: \(category)")
        }
        return lines.joined(separator: "\n")
    }
}

/// Zero-network extraction of allowed web links in message text for `.contextMenu`
/// (`Open in Safari`, `Copy Link`, `Share…`).
enum AidenMessageWebLinks {
    static let maxLinks = 3

    static func extract(from text: String) -> [URL] {
        guard text.contains("http://") || text.contains("https://") else { return [] }
        guard let detector = try? NSDataDetector(types: NSTextCheckingResult.CheckingType.link.rawValue) else {
            return []
        }
        let range = NSRange(text.startIndex..<text.endIndex, in: text)
        var results: [URL] = []
        var seen = Set<String>()
        detector.enumerateMatches(in: text, options: [], range: range) { match, _, stop in
            guard let url = match?.url,
                  AidenLinkPolicy.isWebLink(url),
                  !AidenLinkPolicy.isUnsafeScheme(url),
                  seen.insert(url.absoluteString).inserted else { return }
            results.append(url)
            if results.count >= maxLinks {
                stop.pointee = true
            }
        }
        return results
    }
}

private struct AidenMessageOutcomeView: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    let outcome: AidenMessageOutcome
    var recoveryAction: AidenMessageOutcomeRecoveryAction? = nil
    var onTryAgain: (() -> Void)? = nil
    var onSwitchModel: (() -> Void)? = nil

    private var detailsText: String {
        AidenMessageOutcomeRecovery.detailsText(for: outcome)
    }

    private func copyDetails() {
        UIPasteboard.general.string = detailsText
        haptics?.play(.selection)
        AccessibilityNotification.Announcement("Copied details").post()
    }

    private func performRecovery(_ action: AidenMessageOutcomeRecoveryAction) {
        haptics?.play(.selection)
        switch action {
        case .tryAgain: onTryAgain?()
        case .switchModel: onSwitchModel?()
        }
    }

    var body: some View {
        let presentation = AidenMessageOutcomePresentation.make(outcome)
        Group {
            if dynamicTypeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    messageSummary(presentation)
                    if let recoveryAction {
                        recoveryButton(recoveryAction, fullWidth: true)
                    }
                }
            } else {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    messageSummary(presentation)
                    if let recoveryAction {
                        recoveryButton(recoveryAction, fullWidth: false)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .transition(.opacity)
        .aidenAnimation(.fade, value: outcome)
        .contextMenu {
            Button {
                copyDetails()
            } label: {
                Label("Copy details", systemImage: "doc.on.doc")
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityActions {
            Button("Copy details") { copyDetails() }
            if let recoveryAction {
                Button(recoveryAction.buttonTitle) { performRecovery(recoveryAction) }
            }
        }
    }

    private func messageSummary(_ presentation: AidenMessageOutcomePresentation) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            Text(presentation.title)
                .aidenType(presentation.isFailure ? .rowTitle : .control)
                .fontWeight(presentation.isFailure ? .semibold : .regular)
                .foregroundStyle(presentation.isFailure ? palette.dangerText : palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
            if let detail = presentation.detail {
                Text(detail)
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private func recoveryButton(_ action: AidenMessageOutcomeRecoveryAction, fullWidth: Bool) -> some View {
        Button {
            performRecovery(action)
        } label: {
            Text(action.buttonTitle)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: fullWidth ? .infinity : nil, alignment: .leading)
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        .contentShape(.rect)
        .accessibilityIdentifier(action.accessibilityIdentifier)
    }
}

/// A quiet "By voice" mark under a message Aiden Live sent for the person on
/// the Mac (contract revision 60).
struct AidenVoiceInputLabel: View {
    var body: some View {
        Label(AidenChatMessage.voiceInputLabel, systemImage: "mic")
            .font(.caption2)
            .foregroundStyle(.secondary)
            .labelStyle(.titleAndIcon)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text("Sent by voice"))
    }
}

/// The transcript's content, top to bottom, unmoved by scrolling: rows report
/// their frames in it, so a frame changes only when layout does, and the
/// reading place is read against the scroll offset when a scroll settles.
enum AidenTranscriptRowSpace {
    static let name = "aiden.transcript.rows"
}
