import SwiftUI

/// Shared by the message and question composers so cancellation remains reachable.
struct AidenChatStopButton: View {
    @Bindable var model: AidenChatViewModel

    var canStop: Bool { model.canControlCurrentRun && !model.isStopping }

    static func label(for model: AidenChatViewModel) -> String {
        model.isStopping ? String(localized: "Stopping response") : String(localized: "Stop response")
    }

    @discardableResult
    func stop() async -> Bool { await model.stop() }

    var body: some View {
        if model.isStreaming {
            AidenComposerStopButton(label: Self.label(for: model), isEnabled: canStop) {
                Task { await stop() }
            }
        }
    }
}

/// The chat's composer: the shared surface, plus what only a chat has. The chat
/// detail view owns `session`, so this view can come and go.
struct AidenComposerView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @Bindable var model: AidenChatViewModel
    let session: AidenComposerSession
    let autoStartVoice: Bool
    @Bindable var attachmentPicker: AidenAttachmentPickerState
    let canToggleAttachments: Bool
    let onToggleAttachmentPicker: () -> Void
    var onLongPressAttachmentButton: (() -> Void)? = nil
    var onPreviewPendingAttachment: ((AidenAttachmentReference) -> Void)? = nil
    var placeholder = "Message Aiden"

    var body: some View {
        AidenComposerSurface(
            session: session,
            config: config,
            controls: Self.controls(for: model),
            onSend: { Task { await model.send() } },
            onStop: model.isStreaming ? { Task { await model.stop() } } : nil,
            onToggleVoice: { Task { await toggleVoice() } },
            accessory: { accessory },
            attachButton: { attachButton },
            modelChip: { modelChip },
            busyControl: {
                if model.showsRunInputOptions { runInputPill }
            },
            footer: {
                if let receipt = model.runInputReceipt {
                    Text(receipt)
                        .font(.caption)
                        .foregroundStyle(palette.secondary)
                        .transition(.opacity)
                }
            }
        )
        .background {
            GeometryReader { proxy in
                let minY = (proxy.frame(in: .named(AidenChatAttachmentCoordinateSpace.name)).minY * 2).rounded() / 2
                Color.clear.preference(
                    key: AidenComposerTopYPreferenceKey.self,
                    value: minY
                )
            }
        }
        .animation(
            reduceMotion ? nil : .smooth(duration: 0.28),
            value: visiblePendingAttachments.isEmpty && model.stagingAttachments.isEmpty
        )
        .task {
            await model.startVoiceForLaunch(if: autoStartVoice) { await toggleVoice() }
        }
        .task(id: model.isReadyForLaunchSend) { model.sendForLaunch() }
    }

    private var config: AidenComposerConfig {
        Self.config(for: model, placeholder: placeholder)
    }

    static func config(for model: AidenChatViewModel, placeholder: String) -> AidenComposerConfig {
        // Bot chats take their model from the Bot.
        var config = AidenComposerConfig.chat(
            model: model.showsComposerModelControl ? model.selectedModelDisplayLabel : nil
        )
        // While a run goes, what's typed steers it or waits as the next turn.
        config.placeholder = model.isStreaming && model.showsRunInputOptions
            ? String(localized: "Steer or add a follow-up")
            : placeholder
        return config
    }

    static func controls(for model: AidenChatViewModel) -> AidenComposerControls {
        AidenComposerControls(
            canSend: model.canSend,
            canStop: model.canControlCurrentRun && !model.isStopping,
            stopLabel: AidenChatStopButton.label(for: model),
            // Its words stay in view, but they can't go anywhere.
            fieldIsDisabled: model.isOwnerRevoked,
            // Dictation is off while a response streams, so the busy Steer/Queue
            // pill takes the mic's place (as on Android).
            offersMic: !(model.isStreaming && model.showsRunInputOptions),
            micIsEnabled: !model.isReadOnlyPresentation && !model.isStreaming && !model.isOwnerRevoked,
            submitsOnReturn: true
        )
    }

    private func toggleVoice() async {
        guard !model.isReadOnlyPresentation else { return }
        model.readAloud.stop()
        await session.toggleVoice()
    }

    @ViewBuilder
    private var accessory: some View {
        if !visiblePendingAttachments.isEmpty || !model.stagingAttachments.isEmpty {
            AidenComposerAttachmentStrip(
                pendingAttachments: visiblePendingAttachments,
                stagingStore: model.attachmentStagingStore,
                loadImageData: { attachment in
                    await model.pendingAttachmentImageData(for: attachment)
                },
                onRemovePending: { attachment in
                    Task { await model.removeAttachment(attachment) }
                },
                onCancelStaging: { id in
                    model.cancelStagingAttachment(id: id)
                },
                onPreviewPending: onPreviewPendingAttachment
            )
            .transition(.move(edge: .bottom).combined(with: .opacity))
        }

        if let selectedSkill = model.selectedSkill {
            HStack(spacing: 6) {
                Image(systemName: "slash.circle")
                    .font(.caption.weight(.medium))
                Text("/\(selectedSkill.name)")
                    .font(.caption.weight(.medium))
                    .lineLimit(1)
                Button {
                    model.clearSelectedSkill()
                } label: {
                    Image(systemName: "xmark")
                        .font(.caption2.weight(.bold))
                }
                .accessibilityLabel("Remove skill \(selectedSkill.name)")
            }
            .foregroundStyle(palette.secondary)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(palette.secondary.opacity(0.12), in: Capsule())
            .transition(.opacity.combined(with: .scale(scale: 0.96)))
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Skill \(selectedSkill.name) selected")
        }

        if !model.composerSuggestions.isEmpty {
            AidenComposerSuggestionList(
                suggestions: model.composerSuggestions,
                onSelect: { suggestion in
                    switch suggestion {
                    case .skill(let entry):
                        model.selectSkillSuggestion(entry)
                    case .agent, .file:
                        model.selectMentionSuggestion(suggestion)
                    }
                }
            )
            .transition(.opacity.combined(with: .move(edge: .bottom)))
        }
    }

    private var attachButton: some View {
        let hint: String = if onLongPressAttachmentButton != nil {
            String(localized: "Tap for attachment options, or touch and hold for quick photos")
        } else if model.acceptsImageAttachments {
            String(localized: "Attach an image or bounded text file")
        } else {
            String(localized: "Attach a bounded text file. This model cannot read images")
        }
        return AidenComposerAttachButton(
            isOpen: attachmentPicker.isPresented,
            isBusy: model.isUploadingAttachment || model.isPreparingAttachments || !model.stagingAttachments.isEmpty,
            showsSpinner: model.stagingAttachments.isEmpty && model.uploadProgress == nil,
            hint: hint,
            coordinateSpace: AidenChatAttachmentCoordinateSpace.name,
            action: onToggleAttachmentPicker,
            onLongPress: onLongPressAttachmentButton
        )
        .disabled(!canToggleAttachments)
    }

    @ViewBuilder
    private var modelChip: some View {
        if model.showsComposerModelControl, let sliderState = model.agentSliderState {
            AidenAgentSliderChip(model: model, state: sliderState)
        } else if model.showsComposerModelControl, !model.visibleProviders.isEmpty {
            AidenModelPickerChip(model: model, accessibilityValue: selectedModelAccessibilityValue)
        } else if model.showsComposerModelControl,
                  let selectedModel = model.selectedModel {
            HStack(spacing: 4) {
                Text(selectedModel.label).lineLimit(1)
                Text("· Hidden")
                    .lineLimit(1)
            }
            .font(.caption)
            .foregroundStyle(palette.secondary)
            .frame(maxWidth: 180, alignment: .leading)
            .frame(minHeight: 44)
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Model")
            .accessibilityValue("\(selectedModel.label), hidden from picker")
        }
    }

    private var visiblePendingAttachments: [AidenAttachmentReference] {
        session.attachments
    }

    /// One pill while a run streams, matching the desktop and Android control:
    /// the mode's name sends in that mode (touch and hold for the menu), and the
    /// chevron opens the same Steer/Queue menu.
    private var runInputPill: some View {
        AidenComposerRunInputPill(
            title: model.runInputMode.busyLabel,
            actionLabel: model.runInputMode.busyActionLabel,
            canSubmit: model.canSubmitRunInput,
            onSubmit: {
                session.stopVoice()
                Task { await model.submitRunInput(model.runInputMode) }
            },
            modeMenu: { runInputModeMenu }
        )
        .disabled(model.isStopping || model.isSubmittingRunInput || model.isReadOnlyPresentation)
        .aidenAnimation(.choose, value: model.runInputMode)
        .aidenAnimation(.fade, value: model.canSubmitRunInput)
    }

    @ViewBuilder
    private var runInputModeMenu: some View {
        ForEach(AidenStreamInputMode.busyModes, id: \.self) { mode in
            Button {
                session.stopVoice()
                if model.runInputMode != mode {
                    haptics?.play(.selection)
                }
                Task { await model.selectRunInputMode(mode) }
            } label: {
                if model.runInputMode == mode {
                    Label {
                        Text(mode.busyLabel)
                        Text(mode.busyDetail)
                    } icon: {
                        Image(systemName: "checkmark")
                    }
                } else {
                    Text(mode.busyLabel)
                    Text(mode.busyDetail)
                }
            }
            .accessibilityAddTraits(model.runInputMode == mode ? .isSelected : [])
        }
    }

    private var selectedModelAccessibilityValue: String {
        guard let selectedModel = model.selectedModel else { return model.selectedModelDisplayLabel }
        guard let level = model.selectedThinkingLevel,
              selectedModel.thinkingLevels?.isEmpty == false
        else { return selectedModel.label }
        return "\(selectedModel.label), \(level.capitalized) thinking"
    }
}

enum AidenVoiceCaptureLifecyclePolicy {
    static func shouldDiscardRecording(for phase: ScenePhase) -> Bool {
        phase == .background
    }
}

/// Lays out its first subview (the shown thinking level word) at its own size,
/// while reporting the widest of all subviews (every level word for the model)
/// when measured for ideal width (`proposal.width == nil`, as `ViewThatFits`
/// does). Stepping `Low → Medium → High` then never flickers between showing
/// and dropping the effort word.
struct AidenLevelWordFit: Layout {
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let shown = subviews.first else { return .zero }
        let size = shown.sizeThatFits(.unspecified)
        guard proposal.width == nil else { return size }
        let widest = subviews.dropFirst().map { $0.sizeThatFits(.unspecified).width }.max() ?? 0
        return CGSize(width: max(size.width, widest), height: size.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (index, subview) in subviews.enumerated() {
            subview.place(at: bounds.origin, proposal: index == 0 ? ProposedViewSize(bounds.size) : .zero)
        }
    }
}

/// The face of the model chip: the model name in foreground and thinking level in secondary.
struct AidenComposerModelChipLabel: View {
    /// What the chip shows on one line, in the order it tries them.
    enum Fit: CaseIterable {
        /// "Claude Sonnet 4.5 Medium"
        case full
        /// "Claude Sonnet 4.5": the level goes first, since the menu shows it.
        case model
        /// Both, each cut short. Only when even the model alone won't fit.
        case shortened
    }

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    let provider: AidenProvider?
    let modelID: String?
    let modelLabel: String
    let thinkingLevel: String?
    /// All thinking levels offered by the current model, used by `AidenLevelWordFit`
    /// to keep the chip's fit decision width-stable across level changes.
    var allThinkingLevels: [String] = []
    /// Optional formatter matching `AidenModel.thinkingLabel(for:)`.
    var thinkingLabelProvider: ((String) -> String)? = nil
    /// For tests: draws one face instead of the first that fits.
    var fit: Fit?

    private func label(for level: String) -> String {
        thinkingLabelProvider?(level) ?? level.capitalized
    }

    private var measurementLevels: [String] {
        guard let thinkingLevel else { return [] }
        if allThinkingLevels.isEmpty { return [thinkingLevel] }
        return allThinkingLevels.contains(thinkingLevel)
            ? allThinkingLevels
            : [thinkingLevel] + allThinkingLevels
    }

    var body: some View {
        Group {
            if dynamicTypeSize.isAccessibilitySize {
                // One text that wraps, so neither half is cut to a few letters.
                Text(thinkingLevel.map { "\(modelLabel) \(label(for: $0))" } ?? modelLabel)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(.leading)
            } else if let fit {
                face(fit)
            } else {
                // The composer keeps one line below the accessibility sizes, so a
                // run starting doesn't change its height. Rather than cut both
                // words, the chip drops the level when the pair won't fit.
                ViewThatFits(in: .horizontal) {
                    face(.full)
                    if thinkingLevel != nil { face(.model) }
                    face(.shortened)
                }
            }
        }
        .aidenType(.control)
        // At accessibility sizes the chip has its own line to use.
        .frame(maxWidth: dynamicTypeSize.isAccessibilitySize ? .infinity : AidenComposerLayout.longestChip, alignment: .leading)
        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        .contentShape(Rectangle())
    }

    @ViewBuilder
    private func face(_ fit: Fit) -> some View {
        switch fit {
        case .full:
            HStack(spacing: AidenSpacing.xs) {
                Text(modelLabel)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .lineLimit(1)
                if let thinkingLevel {
                    AidenLevelWordFit {
                        Text(label(for: thinkingLevel))
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                        ForEach(measurementLevels, id: \.self) { level in
                            Text(label(for: level))
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                                .hidden()
                                .accessibilityHidden(true)
                        }
                    }
                }
            }
            .fixedSize(horizontal: true, vertical: false)
        case .shortened:
            HStack(spacing: AidenSpacing.xs) {
                Text(modelLabel)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .lineLimit(1)
                if let thinkingLevel {
                    Text(label(for: thinkingLevel))
                        .foregroundStyle(palette.secondary)
                        .lineLimit(1)
                }
            }
        case .model:
            Text(modelLabel)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .lineLimit(1)
                .fixedSize(horizontal: true, vertical: false)
        }
    }
}

/// Compact composer palette for `/` skills and `@` roster/file mentions. The
/// panel is presentation only: skills hand the Mac an opaque lease, mentions
/// insert display text. It inherits the composer glass surface rather than
/// introducing a second floating container.
private struct AidenComposerSuggestionList: View {
    @Environment(\.aidenPalette) private var palette
    let suggestions: [AidenComposerSuggestion]
    let onSelect: (AidenComposerSuggestion) -> Void

    private let maximumRows = 6

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(suggestions.prefix(maximumRows))) { suggestion in
                Button {
                    onSelect(suggestion)
                } label: {
                    row(for: suggestion)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .disabled(isDisabled(suggestion))
                if suggestion.id != suggestions.prefix(maximumRows).last?.id {
                    Divider().opacity(0.35)
                }
            }
        }
        .background(palette.raised.opacity(0.72), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .accessibilityElement(children: .contain)
    }

    private func isDisabled(_ suggestion: AidenComposerSuggestion) -> Bool {
        if case .skill(let entry) = suggestion { return !entry.available }
        return false
    }

    @ViewBuilder
    private func row(for suggestion: AidenComposerSuggestion) -> some View {
        switch suggestion {
        case .skill(let entry):
            HStack(spacing: 8) {
                Image(systemName: "slash.circle")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(palette.secondary)
                    .frame(width: 18)
                VStack(alignment: .leading, spacing: 1) {
                    Text("/\(entry.name)")
                        .font(.callout.weight(.medium))
                        .foregroundStyle(entry.available ? palette.foreground : palette.secondary)
                        .lineLimit(1)
                    Text(entry.available ? entry.description : (entry.unavailableReason ?? ""))
                        .font(.caption)
                        .foregroundStyle(palette.secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 8)
                Text(entry.source.rawValue)
                    .font(.caption2)
                    .foregroundStyle(palette.secondary.opacity(0.85))
                    .lineLimit(1)
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel(
                entry.available
                    ? "Skill \(entry.name)"
                    : "Skill \(entry.name), unavailable"
            )
        case .agent(let agent):
            HStack(spacing: 8) {
                Image(systemName: "person.crop.square")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(palette.secondary)
                    .frame(width: 18)
                Text(agent.label)
                    .font(.callout.weight(.medium))
                    .foregroundStyle(palette.foreground)
                    .lineLimit(1)
                Spacer(minLength: 8)
                Text("agent")
                    .font(.caption2)
                    .foregroundStyle(palette.secondary.opacity(0.85))
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Mention agent \(agent.label)")
        case .file(let entry):
            HStack(spacing: 8) {
                Image(systemName: "doc")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(palette.secondary)
                    .frame(width: 18)
                Text(entry.displayPath)
                    .font(.callout.weight(.medium))
                    .foregroundStyle(palette.foreground)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer(minLength: 8)
                Text("file")
                    .font(.caption2)
                    .foregroundStyle(palette.secondary.opacity(0.85))
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Mention file \(entry.displayPath)")
        }
    }
}
