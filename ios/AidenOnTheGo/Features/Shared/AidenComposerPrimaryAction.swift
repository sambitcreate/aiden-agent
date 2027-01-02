import SwiftUI

/// What the composer's one round button does right now. With text it sends;
/// while a run goes and the field is empty it stops; with an empty field and
/// a microphone it talks (tap to start, or hold and speak); while listening it
/// ends the recording.
enum AidenComposerPrimaryActionState: Equatable, Sendable {
    case send(isEnabled: Bool)
    case stop(isEnabled: Bool)
    case talk(isEnabled: Bool)
    case recording

    static func resolve(
        hasText: Bool,
        canSend: Bool,
        isRunning: Bool,
        canStop: Bool,
        voiceAvailable: Bool,
        isRecording: Bool
    ) -> Self {
        if isRecording { return .recording }
        // Text always wins: typing during a run queues the next message.
        if hasText { return .send(isEnabled: canSend) }
        if isRunning { return .stop(isEnabled: canStop) }
        if voiceAvailable { return .talk(isEnabled: true) }
        return .send(isEnabled: false)
    }

    /// Talk and recording read a press as a tap or a hold; send and stop only tap.
    var acceptsHold: Bool {
        switch self {
        case .talk(let isEnabled): isEnabled
        case .recording: true
        case .send, .stop: false
        }
    }

    var isEnabled: Bool {
        switch self {
        case .send(let isEnabled), .stop(let isEnabled), .talk(let isEnabled): isEnabled
        case .recording: true
        }
    }
}

/// Tells a tap from a hold on the talk button. A press that lasts past the
/// hold delay begins hold-to-talk, and letting go ends it; a shorter press is
/// a tap. A SwiftUI button reports its release (`pressEnded`) and its action
/// (`activated`) in no fixed order, and only the release when the finger
/// slides off, so each hold ends exactly once whichever arrives first.
///
/// A press that began on Talk or recording stays the tracker's until its
/// action, even when the button turns into Send under the finger (the
/// recording ended by itself and left words in the field). Its release then
/// only ends the hold: it never sends what was just dictated.
struct AidenHoldToTalkTracker: Equatable, Sendable {
    enum Event: Equatable, Sendable { case tap, holdBegan, holdEnded }
    /// What the button's action does once the tracker has read the press.
    enum Activation: Equatable, Sendable {
        case send, stop
        case talk(Event)
    }

    static let holdDelay: Duration = .milliseconds(300)

    private(set) var isPressed = false
    private(set) var isHolding = false
    /// The release already ended a hold; the action that may follow is spent.
    private var releaseEndedHold = false
    /// The current press began on Talk or recording, so its action is ours.
    private var ownsPress = false
    /// The button still reads a press as a tap or a hold.
    private var acceptsHold = true

    mutating func press() {
        isPressed = true
        isHolding = false
        releaseEndedHold = false
        ownsPress = true
        acceptsHold = true
    }

    /// The button changed what it does. A press still down keeps its claim on
    /// the action; one that slid off without an action gives it up, so a later
    /// Send isn't swallowed.
    mutating func stateChanged(acceptsHold: Bool) {
        self.acceptsHold = acceptsHold
        if !isPressed, !acceptsHold { ownsPress = false }
    }

    mutating func holdTimerFired() -> Event? {
        guard isPressed, !isHolding, acceptsHold else { return nil }
        isHolding = true
        return .holdBegan
    }

    mutating func pressEnded() -> Event? {
        guard isPressed else { return nil }
        isPressed = false
        guard isHolding else { return nil }
        isHolding = false
        releaseEndedHold = true
        return .holdEnded
    }

    mutating func activated() -> Event? {
        ownsPress = false
        if releaseEndedHold {
            releaseEndedHold = false
            return nil
        }
        if isHolding {
            isHolding = false
            isPressed = false
            return .holdEnded
        }
        return .tap
    }

    /// The button's action, read against what the button shows now. A press
    /// that began on Talk or recording is never a Send or a Stop, and a tap
    /// that ends on Send (the recording a tap meant to stop already stopped)
    /// does nothing more.
    mutating func activation(in state: AidenComposerPrimaryActionState) -> Activation? {
        if ownsPress || state.acceptsHold {
            guard let event = activated() else { return nil }
            if event == .tap, !state.acceptsHold { return nil }
            return .talk(event)
        }
        switch state {
        case .send: return .send
        case .stop: return .stop
        case .talk, .recording: return nil
        }
    }
}

/// The composer's round primary button: Send, Stop or Talk in one place, so
/// the field never shifts as the state changes. It matches the existing
/// `AidenComposerSendButton` and `AidenComposerStopButton` and sizes with them.
struct AidenComposerPrimaryAction: View {
    let state: AidenComposerPrimaryActionState
    var onSend: () -> Void = {}
    var onStop: () -> Void = {}
    /// A tap on Talk (start listening) or on the recording button (stop).
    var onTalkTap: () -> Void = {}
    var onHoldBegan: () -> Void = {}
    var onHoldEnded: () -> Void = {}
    /// Dictation without a hold, offered to VoiceOver as an action on Talk.
    var onDictate: (() -> Void)? = nil
    /// The surface's own VoiceOver name for Send ("Send message") or Stop
    /// ("Stop response"), in place of the plain one.
    var sendLabel: String? = nil
    var stopLabel: String? = nil
    /// What a tap on Talk does, said the surface's way ("New voice chat"),
    /// and its hint; the hold is added to the hint.
    var talkLabel: String? = nil
    var talkHint: String? = nil

    @AidenComposerActionSize private var actionSize
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var tracker = AidenHoldToTalkTracker()
    @State private var isPressed = false

    var body: some View {
        Button(action: activate) {
            Image(systemName: symbol)
                .font(.body.weight(.semibold))
                .dynamicTypeSize(...AidenComposerLayout.largestGlyphSize)
                .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                .frame(width: actionSize, height: actionSize)
        }
        .buttonStyle(AidenComposerPrimaryActionStyle(state: state, isPressed: $isPressed))
        .disabled(!state.isEnabled)
        .animation(reduceMotion ? nil : .snappy(duration: 0.18), value: state)
        .onChange(of: state, initial: true) { _, state in
            tracker.stateChanged(acceptsHold: state.acceptsHold)
        }
        .onChange(of: isPressed) { _, pressed in
            if pressed {
                if state.acceptsHold { tracker.press() }
            } else {
                // A hold ends on release even if the button turned into Send
                // under the finger; the tracker ignores presses it never took.
                deliver(tracker.pressEnded())
            }
        }
        .task(id: isPressed) {
            guard isPressed, state.acceptsHold else { return }
            try? await Task.sleep(for: AidenHoldToTalkTracker.holdDelay)
            guard !Task.isCancelled else { return }
            deliver(tracker.holdTimerFired())
        }
        .accessibilityLabel(label)
        .accessibilityHint(hint)
        .accessibilityActions {
            if state == .talk(isEnabled: true), let onDictate {
                Button("Dictate", action: onDictate)
            }
        }
    }

    private var hint: Text {
        guard state == .talk(isEnabled: true) else { return Text("") }
        let hold = String(localized: "Or hold and speak, then let go.")
        guard let talkHint, !talkHint.isEmpty else { return Text(hold) }
        return Text("\(talkHint) \(hold)")
    }

    private var symbol: String {
        switch state {
        case .send: "arrow.up"
        case .stop: "stop.fill"
        case .talk: "waveform"
        case .recording: "stop.fill"
        }
    }

    private var label: Text {
        switch state {
        case .send: sendLabel.map { Text($0) } ?? Text("Send")
        case .stop: stopLabel.map { Text($0) } ?? Text("Stop")
        case .talk: talkLabel.map { Text($0) } ?? Text("Talk")
        case .recording: Text("Stop recording")
        }
    }

    private func activate() {
        switch tracker.activation(in: state) {
        case .send: onSend()
        case .stop: onStop()
        case .talk(let event): deliver(event)
        case nil: break
        }
    }

    private func deliver(_ event: AidenHoldToTalkTracker.Event?) {
        switch event {
        case .tap: onTalkTap()
        case .holdBegan: onHoldBegan()
        case .holdEnded: onHoldEnded()
        case nil: break
        }
    }
}

/// Paints the state's fill and reports the press, which the hold timer reads.
private struct AidenComposerPrimaryActionStyle: ButtonStyle {
    let state: AidenComposerPrimaryActionState
    @Binding var isPressed: Bool

    func makeBody(configuration: Configuration) -> some View {
        AidenComposerPrimaryActionBody(label: configuration.label, state: state, isPressed: configuration.isPressed)
            .onChange(of: configuration.isPressed, initial: false) { _, pressed in isPressed = pressed }
    }
}

private struct AidenComposerPrimaryActionBody<Label: View>: View {
    let label: Label
    let state: AidenComposerPrimaryActionState
    let isPressed: Bool

    @Environment(\.aidenPalette) private var palette
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        label
            .foregroundStyle(foreground)
            .background(fill, in: Circle())
            .contentShape(Circle())
    }

    private var foreground: Color {
        guard isEnabled else { return palette.secondary }
        return switch state {
        case .stop: palette.danger
        case .recording: Color(aidenHex: palette.solidFill(.danger).contentHex)
        case .send, .talk: Color(aidenHex: palette.solidFill(.accent).contentHex)
        }
    }

    private var fill: Color {
        guard isEnabled else { return palette.foreground.opacity(colorScheme == .dark ? 0.18 : 0.12) }
        switch state {
        case .stop:
            return palette.danger.opacity(isPressed ? 0.24 : 0.14)
        case .recording:
            let solid = palette.solidFill(.danger)
            return Color(aidenHex: isPressed ? solid.pressedHex : solid.fillHex)
        case .send, .talk:
            let solid = palette.solidFill(.accent)
            return Color(aidenHex: isPressed ? solid.pressedHex : solid.fillHex)
        }
    }
}

#Preview("Composer primary action") {
    HStack(spacing: AidenSpacing.l) {
        AidenComposerPrimaryAction(state: .send(isEnabled: true))
        AidenComposerPrimaryAction(state: .send(isEnabled: false))
        AidenComposerPrimaryAction(state: .stop(isEnabled: true))
        AidenComposerPrimaryAction(state: .talk(isEnabled: true))
        AidenComposerPrimaryAction(state: .recording)
    }
    .padding()
}
