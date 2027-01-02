import SwiftUI
import UIKit

/// Short, single-line sample prompts for Home's empty composer so the field
/// stays single-line at rest on every compact iPhone width.
enum AidenHomeComposerPlaceholder {
    static let prompts: [String] = [
        String(localized: "Ask anything…"),
        String(localized: "Let’s build…"),
        String(localized: "Plan something…"),
        String(localized: "Start a task…"),
    ]

    static var defaultPrompt: String { prompts[0] }

    static func prompt(at index: Int) -> String {
        guard !prompts.isEmpty else { return "" }
        return prompts[abs(index) % prompts.count]
    }
}

/// What a composer offers. Everything that changes with the conversation's
/// moment-to-moment state is in `AidenComposerControls`.
struct AidenComposerConfig: Equatable {
    var placeholder: String
    /// Stable VoiceOver label for the text field when `placeholder` cycles visually.
    var fieldAccessibilityLabel: String? = nil
    /// Renders the placeholder as an animatable SwiftUI overlay instead of UIKit's
    /// static `prompt:`, allowing smooth fade-out / fade-in transitions.
    var usesAnimatedPlaceholderOverlay = false
    /// Opacity of the animated placeholder overlay (`0...1`).
    var placeholderOpacity: Double = 1
    var showsModelChip: Bool
    var showsMic: Bool
    var showsAttachments: Bool
    var maxLines: Int
    /// One round button for Send and Talk: tap Talk for the mic's own action,
    /// or hold it to dictate into the field, with the level meter beside it.
    var holdToTalk = false

    /// `model` names the chat's model; nil when the chat has no model to show.
    static func chat(model: String?) -> Self {
        Self(
            placeholder: "Message Aiden",
            showsModelChip: model != nil,
            showsMic: true,
            showsAttachments: true,
            maxLines: 6
        )
    }

    /// A Bot's model is set on the Bot, never from its composer.
    static func bot() -> Self {
        Self(
            placeholder: "Message",
            showsModelChip: false,
            showsMic: true,
            showsAttachments: true,
            maxLines: 6
        )
    }

    /// Home's composer starts a new chat: no model to show yet and nothing to
    /// attach to. Tapping Talk starts a voice chat; holding it dictates into
    /// the field, and the words stay there when it's let go. The mic beside
    /// it dictates with a tap.
    static func home(
        placeholder: String = AidenHomeComposerPlaceholder.defaultPrompt,
        placeholderOpacity: Double = 1
    ) -> Self {
        Self(
            placeholder: placeholder,
            fieldAccessibilityLabel: AidenHomeComposerPlaceholder.defaultPrompt,
            usesAnimatedPlaceholderOverlay: true,
            placeholderOpacity: placeholderOpacity,
            showsModelChip: false,
            showsMic: true,
            showsAttachments: false,
            maxLines: 5,
            holdToTalk: true
        )
    }
}

/// The conversation's current say over the composer's controls.
struct AidenComposerControls: Equatable {
    /// Nil allows Send whenever the session holds something to send.
    var canSend: Bool?
    var sendLabel = String(localized: "Send message")
    var canStop = true
    var stopLabel = String(localized: "Stop response")
    var fieldIsDisabled = false
    /// False while another control takes the mic's place.
    var offersMic = true
    var micIsEnabled = true
    /// What the mic does when it isn't dictating into the field: Home's
    /// starts a voice chat instead.
    var micLabel = String(localized: "Start voice input")
    var micHint: String? = nil
    var submitsOnReturn = false
    /// What takes Send's place while there's nothing to send (Home's Live call).
    var idleAction: AidenComposerIdleAction? = nil
}

/// A filled action shown in Send's place while the field is empty.
struct AidenComposerIdleAction: Equatable {
    var label: String
    var hint: String
    var systemImage: String
    var identifier: String
}

enum AidenComposerLayout {
    /// A control grows with the text, but never below a full target, and never so
    /// far that a row of them leaves the screen at the largest text sizes.
    static func actionSize(scaled: CGFloat) -> CGFloat {
        min(max(44, scaled), 60)
    }

    /// Below this a chip no longer names its model, so it moves to its own line.
    static let shortestChip: CGFloat = 72

    /// Room for "Claude Sonnet 4.5 · Medium" whole at the default size, and the
    /// model alone up to the largest standard size. A run's extra controls take
    /// width from the chip, which then drops the level first.
    static let longestChip: CGFloat = 240

    /// The glyphs stop here so they stay inside a control that has stopped growing.
    static let largestGlyphSize = DynamicTypeSize.accessibility1

    static func lineRange(maxLines: Int) -> ClosedRange<Int> {
        1...max(1, maxLines)
    }

    /// The field's height for `lineCount` lines of text. It stops at `maxLines`;
    /// past that the field scrolls.
    static func fieldHeight(
        lineCount: Int,
        lineHeight: CGFloat,
        verticalInset: CGFloat,
        maxLines: Int
    ) -> CGFloat {
        let visibleLines = min(max(lineCount, 1), max(maxLines, 1))
        return CGFloat(visibleLines) * lineHeight + verticalInset * 2
    }
}

/// The side of a composer control at the current text size.
@propertyWrapper
struct AidenComposerActionSize: DynamicProperty {
    @ScaledMetric(relativeTo: .body) private var scaled: CGFloat = 40

    var wrappedValue: CGFloat { AidenComposerLayout.actionSize(scaled: scaled) }
}

/// The one composer chats and Bots share: a Liquid Glass surface around the
/// field and its controls. Input state lives in the session, so this view can
/// leave the hierarchy without ending anything.
///
/// The slots hold what only one kind of conversation has. `onStop` is non-nil
/// while a run can be stopped; `busyControl` sits beside Stop, in Send's place.
struct AidenComposerSurface<
    Accessory: View,
    AttachButton: View,
    ModelChip: View,
    BusyControl: View,
    Footer: View
>: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase
    @AidenComposerActionSize private var actionSize
    @ScaledMetric(relativeTo: .body) private var lineHeight: CGFloat = 22
    @Bindable private var session: AidenComposerSession

    private let config: AidenComposerConfig
    private let controls: AidenComposerControls
    private let onSend: () -> Void
    private let onStop: (() -> Void)?
    private let onToggleVoice: (() -> Void)?
    private let onIdleAction: (() -> Void)?
    private let onFocusChange: ((Bool) -> Void)?
    private let accessory: Accessory
    private let attachButton: AttachButton
    private let modelChip: ModelChip
    private let busyControl: BusyControl
    private let footer: Footer

    init(
        session: AidenComposerSession,
        config: AidenComposerConfig,
        controls: AidenComposerControls = AidenComposerControls(),
        onSend: @escaping () -> Void,
        onStop: (() -> Void)?,
        onToggleVoice: (() -> Void)? = nil,
        onIdleAction: (() -> Void)? = nil,
        onFocusChange: ((Bool) -> Void)? = nil,
        @ViewBuilder accessory: () -> Accessory = { EmptyView() },
        @ViewBuilder attachButton: () -> AttachButton = { EmptyView() },
        @ViewBuilder modelChip: () -> ModelChip = { EmptyView() },
        @ViewBuilder busyControl: () -> BusyControl = { EmptyView() },
        @ViewBuilder footer: () -> Footer = { EmptyView() }
    ) {
        self.session = session
        self.config = config
        self.controls = controls
        self.onSend = onSend
        self.onStop = onStop
        self.onToggleVoice = onToggleVoice
        self.onIdleAction = onIdleAction
        self.onFocusChange = onFocusChange
        self.accessory = accessory()
        self.attachButton = attachButton()
        self.modelChip = modelChip()
        self.busyControl = busyControl()
        self.footer = footer()
    }

    /// The chip needs a row of its own, and so do accessibility text sizes.
    private var isStacked: Bool { config.showsModelChip || dynamicTypeSize.isAccessibilitySize }

    var body: some View {
        AidenComposerGlassContainer {
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                // Apply accessory/footer padding directly to emitted subviews
                // without an extra VStack wrapper so child transitions and the
                // outer VStack spacing stay intact while empty builders add
                // zero phantom height.
                Group(subviews: accessory) { subviews in
                    ForEach(subviews) { subview in
                        subview
                            .padding(.horizontal, AidenSpacing.s)
                            .padding(.top, AidenSpacing.xs)
                    }
                }
                if isStacked {
                    field
                    stackedControls
                } else {
                    HStack(alignment: .bottom, spacing: AidenSpacing.xs) {
                        if config.showsAttachments { attachButton }
                        field
                        actions
                    }
                }
                Group(subviews: footerContent) { subviews in
                    ForEach(subviews) { subview in
                        subview
                            .padding(.horizontal, AidenSpacing.s)
                            .padding(.bottom, AidenSpacing.xs)
                    }
                }
            }
            .padding(AidenSpacing.xs)
            // The surface is stable around its own controls: plain, not
            // interactive, glass, so streamed updates don't recompute it.
            .aidenComposerGlass()
        }
        // A finger can't let go of a button that's gone, or of a phone that
        // left the app: either ends the hold, and keeps what was said.
        .onDisappear(perform: endAbandonedHold)
        .onChange(of: scenePhase) { _, phase in
            if phase != .active { endAbandonedHold() }
        }
    }

    @ViewBuilder
    private var footerContent: some View {
        footer
        if let error = session.voiceErrorMessage, !session.isRecording {
            Text(error)
                .font(.caption)
                .foregroundStyle(.red)
        }
    }

    /// One row, where a chip short of room shortens, so at the usual sizes a run
    /// starting doesn't change the composer's height. When even a short chip won't
    /// fit, and always at accessibility sizes, the chip takes its own line.
    @ViewBuilder
    private var stackedControls: some View {
        if dynamicTypeSize.isAccessibilitySize {
            chipLineControls
        } else {
            ViewThatFits(in: .horizontal) {
                controlRow
                chipLineControls
            }
        }
    }

    private var controlRow: some View {
        HStack(spacing: AidenSpacing.xs) {
            attachment
            chip
                .frame(
                    minWidth: AidenComposerLayout.shortestChip,
                    idealWidth: AidenComposerLayout.shortestChip,
                    maxWidth: AidenComposerLayout.longestChip,
                    alignment: .leading
                )
                .layoutPriority(1)
            Spacer(minLength: 0)
            // The chip is what shortens, never these.
            HStack(spacing: AidenSpacing.xs) { actions }
                .fixedSize(horizontal: true, vertical: false)
        }
    }

    /// The run controls take a further line of their own if they need it.
    /// The primary action never moves between layouts: a layout change would
    /// make a new button under a finger that's holding it.
    private var chipLineControls: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            chip
            if usesPrimaryAction {
                HStack(spacing: AidenSpacing.xs) {
                    attachment
                    Spacer(minLength: 0)
                    holdToTalkActions
                }
            } else {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.xs) {
                        attachment
                        Spacer(minLength: 0)
                        actions
                    }
                    VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                        HStack(spacing: AidenSpacing.xs) {
                            attachment
                            mic
                        }
                        HStack(spacing: AidenSpacing.xs) {
                            Spacer(minLength: 0)
                            runControls
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private var attachment: some View {
        if config.showsAttachments { attachButton }
    }

    @ViewBuilder
    private var chip: some View {
        if config.showsModelChip { modelChip }
    }

    private var field: some View {
        let verticalInset = AidenSpacing.s
        return TextField(
            config.fieldAccessibilityLabel ?? config.placeholder,
            text: fieldText,
            prompt: config.usesAnimatedPlaceholderOverlay
                ? Text("")
                : Text(config.placeholder).foregroundStyle(palette.secondary),
            axis: .vertical
        )
        .overlay(alignment: .leading) {
            if config.usesAnimatedPlaceholderOverlay, session.text.isEmpty {
                Text(config.placeholder)
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
                    .opacity(config.placeholderOpacity)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
        }
        .lineLimit(AidenComposerLayout.lineRange(maxLines: config.maxLines))
        .background(AidenComposerFieldReach(request: session.keyboardRequest, onFocusChange: onFocusChange))
        .padding(.horizontal, isStacked ? AidenSpacing.m : AidenSpacing.xs)
        .padding(.leading, !isStacked && !config.showsAttachments ? AidenSpacing.s : 0)
        .padding(.vertical, verticalInset)
        .frame(
            minHeight: isStacked ? nil : actionSize,
            maxHeight: AidenComposerLayout.fieldHeight(
                lineCount: config.maxLines,
                lineHeight: lineHeight,
                verticalInset: verticalInset,
                maxLines: config.maxLines
            )
        )
        .fixedSize(horizontal: false, vertical: true)
        // Hold to talk keeps the field, and so the keyboard, while the mic
        // works; the words it writes are the only edit until it's done.
        .disabled(controls.fieldIsDisabled || (session.isVoiceBusy && !usesPrimaryAction))
        .submitLabel(controls.submitsOnReturn ? .send : .return)
        .onSubmit {
            guard controls.submitsOnReturn, onStop == nil else { return }
            send()
        }
    }

    /// While dictation writes the field, typing waits for it.
    private var fieldText: Binding<String> {
        guard usesPrimaryAction else { return $session.text }
        return Binding(
            get: { session.text },
            set: { newValue in
                guard !session.isVoiceBusy else { return }
                session.text = newValue
            }
        )
    }

    @ViewBuilder
    private var actions: some View {
        if usesPrimaryAction {
            holdToTalkActions
        } else {
            mic
            runControls
        }
    }

    @ViewBuilder
    private var mic: some View {
        // A dictation already running keeps its stop control, whatever else
        // has taken the mic's place.
        if config.showsMic, controls.offersMic || session.isRecording {
            micButton
        }
    }

    /// Send turns into Stop in place while a run goes, so the button never
    /// moves under the thumb (`AidenComposerPrimaryAction`).
    @ViewBuilder
    private var runControls: some View {
        if onStop != nil {
            busyControl
        }
        // The idle action (live voice) stands in for Send only while the
        // field is empty and nothing runs; otherwise Send and Stop share
        // one place.
        if onStop == nil, let idle = controls.idleAction, let onIdleAction,
            !session.hasContent, !session.isRecording
        {
            AidenComposerIdleActionButton(idle: idle, action: onIdleAction)
        } else {
            AidenComposerPrimaryAction(
                state: onStop == nil
                    ? .send(isEnabled: controls.canSend ?? session.hasContent)
                    : .stop(isEnabled: controls.canStop),
                onSend: send,
                onStop: { onStop?() },
                sendLabel: controls.sendLabel,
                stopLabel: controls.stopLabel
            )
        }
    }

    private var micButton: some View {
        Button {
            if let onToggleVoice {
                onToggleVoice()
            } else {
                Task { await session.toggleVoice() }
            }
        } label: {
            Group {
                if session.isRecording {
                    AidenListeningWaveform(isAnimated: !reduceMotion)
                } else {
                    Image(systemName: "mic")
                        .font(.body.weight(.medium))
                        .dynamicTypeSize(...AidenComposerLayout.largestGlyphSize)
                }
            }
            .frame(width: actionSize, height: actionSize)
        }
        .disabled(!session.isRecording && (!controls.micIsEnabled || session.isVoiceBusy))
        .accessibilityLabel(session.isRecording ? String(localized: "Stop voice input") : controls.micLabel)
        .accessibilityHint(session.isRecording ? "" : controls.micHint ?? "")
    }

    /// Dictation ends before Send reads the words, so nothing lands after it.
    private func send() {
        session.stopVoice()
        onSend()
    }

    // MARK: Hold to talk

    /// A run's Stop keeps the usual controls.
    private var usesPrimaryAction: Bool { config.holdToTalk && onStop == nil }

    @ViewBuilder
    private var holdToTalkActions: some View {
        if session.isRecording {
            AidenAudioLevelMeter(levels: session.audioLevels, maxHeight: 20)
                .padding(.horizontal, AidenSpacing.xs)
                // As tall as Talk, so a bottom-aligned row centres it on Stop.
                .frame(height: actionSize)
                .transition(reduceMotion ? .identity : .opacity)
        } else if config.showsMic, controls.offersMic {
            dictateButton
        }
        // Live voice takes Talk's place while the field is empty, as it takes
        // Send's in a chat; the mic beside it still dictates.
        if let idle = controls.idleAction, let onIdleAction,
            !session.hasContent, !session.isRecording
        {
            AidenComposerIdleActionButton(idle: idle, action: onIdleAction)
        } else {
            holdToTalkPrimaryAction
        }
    }

    private var holdToTalkPrimaryAction: some View {
        AidenComposerPrimaryAction(
            state: .resolve(
                hasText: session.hasContent,
                canSend: controls.canSend ?? session.hasContent,
                isRunning: false,
                canStop: false,
                // Talk stays put while the mic starts, so a hold isn't cut short.
                voiceAvailable: config.showsMic && controls.offersMic && controls.micIsEnabled,
                isRecording: session.isRecording
            ),
            onSend: send,
            onTalkTap: talkTapped,
            onHoldBegan: { Task { await session.beginHoldToTalk() } },
            onHoldEnded: { Task { await session.endHoldToTalk() } },
            onDictate: dictate,
            sendLabel: controls.sendLabel,
            talkLabel: controls.micLabel,
            talkHint: controls.micHint
        )
    }

    /// The mic beside Talk dictates with a tap, the way a hold does, for
    /// anyone who'd rather not hold, VoiceOver among them.
    private var dictateButton: some View {
        Button(action: dictate) {
            Image(systemName: "mic")
                .font(.body.weight(.medium))
                .dynamicTypeSize(...AidenComposerLayout.largestGlyphSize)
                .frame(width: actionSize, height: actionSize)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .foregroundStyle(.primary)
        .disabled(!controls.micIsEnabled || session.isVoiceBusy)
        .accessibilityLabel(Text("Dictate"))
        .accessibilityHint(Text("Turns what you say into text in the field."))
    }

    private func dictate() {
        guard !session.isVoiceBusy else { return }
        Task { await session.toggleVoice() }
    }

    private func endAbandonedHold() {
        guard session.isHoldingToTalk else { return }
        Task { await session.endHoldToTalk() }
    }

    /// A tap while recording ends it and keeps the words; otherwise it's the
    /// mic's own action (Home's voice chat), once the mic is free.
    private func talkTapped() {
        if session.isRecording {
            Task { await session.toggleVoice() }
        } else if session.isVoiceBusy {
            return
        } else if let onToggleVoice {
            onToggleVoice()
        } else {
            Task { await session.toggleVoice() }
        }
    }
}

/// Send, on the surface and wherever a conversation puts it beside Stop.
struct AidenComposerSendButton: View {
    @AidenComposerActionSize private var actionSize
    let label: String
    let isEnabled: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: "arrow.up")
                .font(.body.weight(.semibold))
                .dynamicTypeSize(...AidenComposerLayout.largestGlyphSize)
                .frame(width: actionSize, height: actionSize)
        }
        .buttonStyle(AidenSolidFillButtonStyle(shape: Circle()))
        .disabled(!isEnabled)
        .accessibilityLabel(label)
    }
}

/// The idle action in Send's place, in Send's own filled circle.
struct AidenComposerIdleActionButton: View {
    @AidenComposerActionSize private var actionSize
    let idle: AidenComposerIdleAction
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: idle.systemImage)
                .font(.body.weight(.semibold))
                .dynamicTypeSize(...AidenComposerLayout.largestGlyphSize)
                .frame(width: actionSize, height: actionSize)
        }
        .buttonStyle(AidenSolidFillButtonStyle(shape: Circle()))
        .accessibilityLabel(idle.label)
        .accessibilityHint(idle.hint)
        .accessibilityIdentifier(idle.identifier)
    }
}

/// Stop stays its own control, apart from the busy pill.
struct AidenComposerStopButton: View {
    @Environment(\.aidenPalette) private var palette
    @AidenComposerActionSize private var actionSize
    let label: String
    let isEnabled: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: "stop.fill")
                .font(.body.weight(.semibold))
                .dynamicTypeSize(...AidenComposerLayout.largestGlyphSize)
                .foregroundStyle(palette.danger)
                .frame(width: actionSize, height: actionSize)
                .background(palette.danger.opacity(0.14), in: Circle())
        }
        .buttonStyle(.plain)
        .disabled(!isEnabled)
        .accessibilityLabel(label)
    }
}

/// Top edge of the composer surface in the conversation's attachment coordinate
/// space, so floating overlays anchor cleanly above stacked or multi-line drafts.
struct AidenComposerTopYPreferenceKey: PreferenceKey {
    static let defaultValue: CGFloat? = nil

    static func reduce(value: inout CGFloat?, nextValue: () -> CGFloat?) {
        value = nextValue() ?? value
    }
}

/// The +: Files, Camera and Photos on tap; instant quick-photo strip on press
/// and hold. It reports its center so overlays can grow out of it, in the
/// conversation's own coordinate space.
struct AidenComposerAttachButton: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @AidenComposerActionSize private var actionSize
    let isOpen: Bool
    let isBusy: Bool
    /// False while an inline upload card already carries progress.
    let showsSpinner: Bool
    let hint: String
    let coordinateSpace: String
    let action: () -> Void
    var onLongPress: (() -> Void)? = nil

    @State private var suppressNextTap = false
    @State private var longPressFeedbackSequence = 0

    var body: some View {
        Button {
            if suppressNextTap {
                suppressNextTap = false
                return
            }
            action()
        } label: {
            Image(systemName: "plus")
                .font(.title3.weight(.medium))
                .dynamicTypeSize(...AidenComposerLayout.largestGlyphSize)
                .foregroundStyle(palette.foreground)
                .frame(width: actionSize, height: actionSize)
                .rotationEffect(.degrees(isOpen ? 45 : 0))
                .animation(reduceMotion ? nil : .spring(duration: 0.28, bounce: 0.1), value: isOpen)
                .opacity(isBusy ? 0.48 : 1)
                .overlay(alignment: .bottomTrailing) {
                    if isBusy, showsSpinner {
                        ProgressView()
                            .controlSize(.mini)
                            .padding(3)
                            .aidenChromeGlass(in: Circle())
                    }
                }
                .contentShape(Circle())
        }
        .buttonStyle(
            AidenAttachButtonPressStyle(
                reduceMotion: reduceMotion,
                onPressEnded: {
                    guard suppressNextTap else { return }
                    DispatchQueue.main.async { suppressNextTap = false }
                }
            )
        )
        .simultaneousGesture(
            LongPressGesture(minimumDuration: 0.32, maximumDistance: 18)
                .onEnded { _ in
                    guard !isOpen, let onLongPress else { return }
                    suppressNextTap = true
                    longPressFeedbackSequence &+= 1
                    onLongPress()
                },
            including: (!isOpen && onLongPress != nil) ? .all : .none
        )
        .sensoryFeedback(
            .impact(flexibility: .soft, intensity: 0.7),
            trigger: longPressFeedbackSequence
        )
        .accessibilityLabel("Add attachment")
        .accessibilityValue(isOpen ? "Open" : "Closed")
        .accessibilityHint(hint)
        .accessibilityActions {
            if !isOpen, let onLongPress {
                Button("Quick attach photo", action: onLongPress)
            }
        }
        .onChange(of: isOpen) { _, open in
            if !open { suppressNextTap = false }
        }
        .background {
            GeometryReader { proxy in
                let frame = proxy.frame(in: .named(coordinateSpace))
                let quantized = CGPoint(
                    x: (frame.midX * 2).rounded() / 2,
                    y: (frame.midY * 2).rounded() / 2
                )
                Color.clear.preference(
                    key: AidenAttachmentButtonCenterPreferenceKey.self,
                    value: quantized
                )
            }
        }
    }
}

/// Local press bloom on the `+` button without turning the outer composer glass
/// container `.interactive()` (which would recompute Liquid Glass during streaming).
private struct AidenAttachButtonPressStyle: ButtonStyle {
    @Environment(\.aidenPalette) private var palette
    let reduceMotion: Bool
    let onPressEnded: () -> Void

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(
                palette.foreground.opacity(configuration.isPressed ? 0.12 : 0),
                in: Circle()
            )
            .scaleEffect(configuration.isPressed && !reduceMotion ? 1.07 : 1)
            .animation(
                reduceMotion ? nil : .spring(duration: 0.22, bounce: 0.15),
                value: configuration.isPressed
            )
            .onChange(of: configuration.isPressed) { wasPressed, isPressed in
                if wasPressed, !isPressed { onPressEnded() }
            }
    }
}

/// Dictation carries on while a question card has the composer's place, so the
/// way to end it stays on screen.
struct AidenComposerListeningBar: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    let session: AidenComposerSession

    var body: some View {
        Group {
            if session.isRecording {
                HStack(spacing: AidenSpacing.s) {
                    AidenListeningWaveform(isAnimated: !reduceMotion)
                    Text("Listening")
                        .font(.footnote)
                        .foregroundStyle(palette.secondary)
                    Spacer(minLength: 0)
                    Button {
                        Task { await session.toggleVoice() }
                    } label: {
                        Text("Stop voice input")
                            .font(.footnote.weight(.semibold))
                            .frame(minHeight: 44)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
                .padding(.horizontal, AidenSpacing.m)
                .aidenChromeGlass(in: Capsule())
                .padding(.bottom, AidenSpacing.s)
                .transition(.opacity)
            }
        }
        .animation(reduceMotion ? nil : .easeOut(duration: 0.18), value: session.isRecording)
    }
}

struct AidenListeningWaveform: View {
    let isAnimated: Bool

    var body: some View {
        TimelineView(.animation(minimumInterval: 1 / 12, paused: !isAnimated)) { context in
            let phase = isAnimated ? context.date.timeIntervalSinceReferenceDate * 7 : 0
            HStack(alignment: .center, spacing: 2) {
                ForEach(0..<5, id: \.self) { index in
                    let offset = Double(index) * 0.85
                    let amplitude = isAnimated ? abs(sin(phase + offset)) : 0.45
                    Capsule(style: .continuous)
                        .frame(width: 2.5, height: 19)
                        .scaleEffect(
                            x: 1,
                            y: (7 + (amplitude * 12)) / 19,
                            anchor: .center
                        )
                }
            }
            .frame(width: 24, height: 22)
        }
        .accessibilityHidden(true)
    }
}

/// Groups the composer's glass so nearby glass blends; a plain stack under Reduce Transparency.
private struct AidenComposerGlassContainer<Content: View>: View {
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @ViewBuilder let content: () -> Content

    var body: some View {
        if !reduceTransparency {
            GlassEffectContainer(spacing: AidenSpacing.s) { content() }
        } else {
            content()
        }
    }
}

private struct AidenComposerGlassModifier: ViewModifier {
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.aidenPalette) private var palette

    let enabled: Bool
    private let shape = RoundedRectangle(cornerRadius: AidenRadius.composer, style: .continuous)

    @ViewBuilder
    func body(content: Content) -> some View {
        if !enabled {
            content
        } else if !reduceTransparency {
            // The whole composer is a stable surface containing its own
            // interactive controls. Marking the container interactive causes
            // Liquid Glass to recompute multiple times during streamed updates.
            content.glassEffect(.regular, in: shape)
        } else {
            content.background(palette.raised, in: shape)
        }
    }
}

/// Messages scroll under the floating composer, and under a Bot's name capsule
/// at the top: the edges soften so the words stay readable; under Reduce
/// Transparency they stay plain.
private struct AidenComposerSoftScrollEdge: ViewModifier {
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    @ViewBuilder
    func body(content: Content) -> some View {
        if !reduceTransparency {
            content.scrollEdgeEffectStyle(.soft, for: [.top, .bottom])
        } else {
            content
        }
    }
}

extension View {
    func aidenComposerGlass(enabled: Bool = true) -> some View {
        modifier(AidenComposerGlassModifier(enabled: enabled))
    }

    func aidenComposerSoftScrollEdge() -> some View {
        modifier(AidenComposerSoftScrollEdge())
    }

    /// Tells the follow whether the transcript fits between the insets
    /// (`containerSize` is that space). A transcript that fits has nothing to keep
    /// in view, and scrolling it would pull it down from the top.
    func aidenReportsTranscriptFit(to follow: AidenTranscriptFollowController) -> some View {
        onScrollGeometryChange(for: Bool.self) { geometry in
            geometry.contentSize.height <= geometry.containerSize.height
        } action: { _, fits in
            follow.updateTranscriptFit(fits)
        }
    }

    /// Rows added above the reader push them down the content. With `anchorID`
    /// set, the next time the content grows the transcript scrolls that row to
    /// the top again, so the reader stays on what they were reading. The scroll
    /// waits for the growth because that is when the new rows have been laid
    /// out; asked any sooner, the scroll resolves against the old layout and does
    /// nothing. The request lapses after a second so later growth, such as a
    /// streaming reply, never moves the reader.
    func aidenKeepsPlaceOnPrepend(anchorID: Binding<String?>, proxy: ScrollViewProxy) -> some View {
        modifier(AidenKeepsPlaceOnPrepend(anchorID: anchorID, proxy: proxy))
    }

    /// The composer is the transcript's bottom inset, and an inset moving scrolls
    /// nothing: without this the latest words slide under a composer that grew.
    func aidenOnComposerInsetChange(_ action: @escaping () -> Void) -> some View {
        onScrollGeometryChange(for: CGFloat?.self) { geometry in
            geometry.contentSize.height > geometry.containerSize.height ? geometry.contentInsets.bottom : nil
        } action: { _, bottomInset in
            if bottomInset != nil { action() }
        }
    }
}

private struct AidenKeepsPlaceOnPrepend: ViewModifier {
    @Binding var anchorID: String?
    let proxy: ScrollViewProxy

    func body(content: Content) -> some View {
        content
            .onScrollGeometryChange(for: CGFloat.self) {
                $0.contentSize.height
            } action: { old, new in
                guard let id = anchorID, new > old else { return }
                anchorID = nil
                proxy.scrollTo(id, anchor: .top)
            }
            .task(id: anchorID) {
                guard anchorID != nil else { return }
                try? await Task.sleep(for: .seconds(1))
                if !Task.isCancelled { anchorID = nil }
            }
    }
}

/// Raises or puts away the keyboard of the composer field it sits behind, and no
/// other. On iOS 26.5 a `@FocusState` bound to a field in the dock's
/// `safeAreaBar` is cut off from the field, inside the bar as well as on the
/// screen: it reads false with the keyboard up, and setting it changes nothing.
/// So this works in UIKit. It looks for the field under its own view
/// controller's view only, where the field is the text input that covers this
/// view, so a chat that isn't showing (on another tab, or under a sheet) can't
/// touch a keyboard in Search, in a sheet or in another chat.
///
/// An ask from before this view appeared is never carried out: the composer
/// coming back after a question card mustn't raise a keyboard nobody asked for.
struct AidenComposerFieldReach: UIViewRepresentable {
    let request: AidenComposerKeyboardRequest?
    var onFocusChange: ((Bool) -> Void)? = nil

    func makeUIView(context: Context) -> ReachView {
        let view = ReachView()
        view.handled = request
        view.onFocusChange = onFocusChange
        view.isUserInteractionEnabled = false
        view.isAccessibilityElement = false
        view.accessibilityElementsHidden = true
        return view
    }

    func updateUIView(_ view: ReachView, context: Context) {
        view.onFocusChange = onFocusChange
        guard let request, request != view.handled else { return }
        view.handled = request
        // After this update's layout, so the field is where it will be.
        DispatchQueue.main.async { view.carryOut(request) }
    }

    final class ReachView: UIView {
        var handled: AidenComposerKeyboardRequest?
        var onFocusChange: ((Bool) -> Void)? {
            didSet {
                if onFocusChange != nil {
                    startObservingFocusIfNeeded()
                } else {
                    stopObservingFocus()
                }
            }
        }
        private var focusObservers: [NSObjectProtocol] = []
        private var lastReportedFocus: Bool?

        deinit {
            for observer in focusObservers {
                NotificationCenter.default.removeObserver(observer)
            }
        }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            if window == nil {
                reportFocus(false)
            } else if onFocusChange != nil {
                startObservingFocusIfNeeded()
            }
        }

        private func startObservingFocusIfNeeded() {
            guard focusObservers.isEmpty else { return }
            let center = NotificationCenter.default
            let beginNames: [Notification.Name] = [
                UITextView.textDidBeginEditingNotification,
                UITextField.textDidBeginEditingNotification,
            ]
            let endNames: [Notification.Name] = [
                UITextView.textDidEndEditingNotification,
                UITextField.textDidEndEditingNotification,
            ]
            for name in beginNames {
                focusObservers.append(
                    center.addObserver(forName: name, object: nil, queue: .main) { [weak self] note in
                        MainActor.assumeIsolated {
                            self?.handleEditingNotification(note, began: true)
                        }
                    })
            }
            for name in endNames {
                focusObservers.append(
                    center.addObserver(forName: name, object: nil, queue: .main) { [weak self] note in
                        MainActor.assumeIsolated {
                            self?.handleEditingNotification(note, began: false)
                        }
                    })
            }
        }

        private func stopObservingFocus() {
            for observer in focusObservers {
                NotificationCenter.default.removeObserver(observer)
            }
            focusObservers.removeAll()
            lastReportedFocus = nil
        }

        private func handleEditingNotification(_ note: Notification, began: Bool) {
            guard let sender = note.object as? UIView else { return }
            let matchesOwnField = ownFields().contains { $0.input === sender }
            guard matchesOwnField else { return }
            reportFocus(began)
        }

        private func reportFocus(_ focused: Bool) {
            guard lastReportedFocus != focused else { return }
            lastReportedFocus = focused
            onFocusChange?(focused)
        }

        func carryOut(_ request: AidenComposerKeyboardRequest) {
            let fields = ownFields()
            if fields.isEmpty {
                // On screen with no field under it: SwiftUI has changed how the
                // field is backed, and every keyboard ask would quietly do nothing.
                if window != nil {
                    AidenDiagnostics.record(.app, event: .keyboardReachMissed, outcome: .degraded, code: .unavailable)
                }
                return
            }
            if request.raises {
                // The field the reach covers most: a text view scrolling behind the
                // dock overlaps it far less than the composer's own field does.
                guard let field = fields.max(by: { $0.overlap < $1.overlap })?.input else { return }
                if !field.isFirstResponder { field.becomeFirstResponder() }
            } else if let field = fields.first(where: { $0.input.isFirstResponder })?.input {
                field.resignFirstResponder()
            }
        }

        /// The editable text inputs under this view's own view controller that
        /// overlap it, with the area of each overlap.
        func ownFields() -> [(input: UIView, overlap: CGFloat)] {
            guard let window else { return [] }
            var root: UIView = self
            while let parent = root.superview, !(root.next is UIViewController) { root = parent }
            let area = convert(bounds, to: window)
            return Self.textInputs(in: root).compactMap { input in
                guard input.window === window else { return nil }
                let overlap = input.convert(input.bounds, to: window).intersection(area)
                guard !overlap.isNull else { return nil }
                return (input, overlap.width * overlap.height)
            }
        }

        /// Text fields, and text views that take typing. A read-only text view
        /// (selectable text, say) is never the composer.
        private static func textInputs(in view: UIView) -> [UIView] {
            if let textView = view as? UITextView { return textView.isEditable ? [textView] : [] }
            if view is UITextField { return [view] }
            return view.subviews.flatMap(textInputs(in:))
        }
    }
}
