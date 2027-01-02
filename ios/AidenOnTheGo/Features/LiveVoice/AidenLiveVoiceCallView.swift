import SwiftUI
import UIKit

/// A Live voice call, full screen (concept 09): the avatar's rings follow the
/// voice, captions run under it, and Camera, Mute and End sit at the bottom.
/// The call starts when this opens from the Live button and ends when it
/// closes, or when Aiden leaves the screen.
struct AidenLiveVoiceCallView: View {
    let model: AidenLiveVoiceCallModel

    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var showsAbout = false
    @State private var showsCamera = false
    /// The screen's height inside the safe area, which sizes the avatar and
    /// caps the captions so the controls always stay on screen.
    @State private var height: CGFloat = 0

    var body: some View {
        VStack(spacing: AidenSpacing.l) {
            topBar
            // The middle gives way, never the bar or the controls: when even a
            // smaller avatar and capped captions don't fit (the largest text
            // sizes, or the ended message), it scrolls, newest at the bottom.
            ViewThatFits(in: .vertical) {
                middle
                ScrollView {
                    middle
                }
                .scrollBounceBehavior(.basedOnSize)
                .defaultScrollAnchor(.bottom)
            }
            controls
        }
        .padding(.horizontal, AidenSpacing.l)
        .padding(.bottom, AidenSpacing.l)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onGeometryChange(for: CGFloat.self) {
            $0.size.height
        } action: {
            height = $0
        }
        .background(palette.canvas.ignoresSafeArea())
        .task {
            if model.phase == .idle { model.start() }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .background { model.endForBackground() }
        }
        .onChange(of: model.phase) { _, phase in
            // The person's own hang-up closes the screen; anything else stays to say why,
            // and says it aloud too, since the call's audio has just gone quiet.
            switch phase {
            case .ended(message: nil): dismiss()
            case .ended(message: let message?): AccessibilityNotification.Announcement(message).post()
            default: break
            }
        }
        .onChange(of: model.isPausedBySystem) { _, paused in
            guard model.phase.isLive else { return }
            AccessibilityNotification.Announcement(
                paused
                    ? String(localized: "Call paused while another call uses audio") : String(localized: "Call resumed")
            ).post()
        }
        .onDisappear { model.end() }
        .sheet(isPresented: $showsCamera) {
            AidenLiveVoiceCameraPicker { jpeg in
                if let jpeg { model.sendFrame(jpeg) }
                showsCamera = false
            }
            .ignoresSafeArea()
        }
        // A container, so the screen's id doesn't replace its controls' own.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("live.call")
    }

    private var middle: some View {
        VStack(spacing: AidenSpacing.l) {
            Spacer(minLength: 0)
            // Reads the voice level in its own body: a level tick redraws the
            // rings only, not `middle`, so `ViewThatFits` doesn't measure again.
            LevelRings(model: model, state: avatarState, size: avatarSize)
            VStack(spacing: AidenSpacing.xs) {
                Text("Aiden")
                    .font(.title2.weight(.bold))
                    .foregroundStyle(palette.foreground)
                    .accessibilityAddTraits(.isHeader)
                statusRow
            }
            Spacer(minLength: 0)
            AidenLiveVoiceCaptionCard(captions: model.captions, maxHeight: captionMaxHeight)
        }
    }

    private struct LevelRings: View {
        let model: AidenLiveVoiceCallModel
        let state: AidenBotAvatarState?
        let size: CGFloat

        var body: some View {
            AidenLiveVoiceAvatarRings(level: model.level, state: state, size: size)
        }
    }

    /// The concept's 280 points where there's room; less on a short screen,
    /// and less again at accessibility text sizes, which give the words room.
    private var avatarSize: CGFloat {
        let largest: CGFloat = dynamicTypeSize.isAccessibilitySize ? 150 : 280
        guard height > 0 else { return largest }
        return min(largest, max(120, height * 0.36))
    }

    /// A long reply scrolls inside the card rather than pushing the controls away.
    private var captionMaxHeight: CGFloat {
        guard height > 0 else { return 200 }
        return max(120, height * (dynamicTypeSize.isAccessibilitySize ? 0.34 : 0.28))
    }

    private var topBar: some View {
        HStack(spacing: AidenSpacing.m) {
            Button {
                model.end()
                dismiss()
            } label: {
                Label("Close", systemImage: "chevron.down")
            }
            .accessibilityHint(model.phase.isLive ? "Ends the call." : "")
            .accessibilityIdentifier("live.close")
            Spacer(minLength: 0)
            machinePill
            Spacer(minLength: 0)
            Button {
                showsAbout = true
            } label: {
                Label("About Live calls", systemImage: "info.circle")
            }
            .accessibilityIdentifier("live.about")
            .popover(isPresented: $showsAbout) {
                Text(
                    "Your computer holds this call with its own Google account. Your voice goes to it and its replies come back here. Nothing from the call is saved to a chat."
                )
                .aidenType(.rowValue)
                .foregroundStyle(palette.foreground)
                .padding(AidenSpacing.l)
                .frame(idealWidth: 300)
                .fixedSize(horizontal: false, vertical: true)
                .presentationCompactAdaptation(.popover)
            }
        }
        .buttonStyle(AidenChromeIconButtonStyle())
    }

    private var machinePill: some View {
        HStack(spacing: AidenSpacing.s) {
            Circle()
                .fill(model.phase.isLive ? palette.success : palette.secondary)
                .frame(width: 8, height: 8)
                .accessibilityHidden(true)
            Text("Voice · \(model.machineName)")
                .aidenType(.chipLabel)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .lineLimit(1)
        }
        .padding(.horizontal, AidenSpacing.l)
        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        .aidenChromeGlass(in: Capsule())
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Voice call with \(model.machineName)")
        .accessibilityIdentifier("live.machine")
    }

    private var statusRow: some View {
        HStack(spacing: AidenSpacing.s) {
            if model.phase.isLive, !model.isMuted, !model.isPausedBySystem {
                AidenAudioLevelMeter(
                    levels: model.levels, barCount: 5, barWidth: 3, maxHeight: 14, tint: palette.foreground
                )
                .accessibilityHidden(true)
            }
            Text(statusText)
                .aidenType(.rowValue)
                .fontWeight(.medium)
                .foregroundStyle(palette.foreground)
                .multilineTextAlignment(.center)
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("live.status")
    }

    private var statusText: LocalizedStringKey {
        switch model.phase {
        case .idle, .connecting: "Connecting…"
        case .listening, .speaking:
            if model.isPausedBySystem {
                "Paused while another call uses audio"
            } else if model.isMuted {
                "Muted"
            } else if model.phase == .speaking {
                "Speaking"
            } else {
                "Listening"
            }
        case .ended: "Call ended"
        }
    }

    private var avatarState: AidenBotAvatarState? {
        switch model.phase {
        case .connecting: .thinking
        case .listening: .waiting
        case .speaking: .writing
        case .idle, .ended: nil
        }
    }

    @ViewBuilder
    private var controls: some View {
        if case .ended(let message) = model.phase {
            VStack(spacing: AidenSpacing.m) {
                if let message {
                    Text(message)
                        .aidenType(.rowValue)
                        .foregroundStyle(palette.secondary)
                        .multilineTextAlignment(.center)
                        .accessibilityIdentifier("live.endedMessage")
                }
                HStack(spacing: AidenSpacing.m) {
                    Button("Close") { dismiss() }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                        .accessibilityIdentifier("live.ended.close")
                    Button("Call again") { model.start() }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                        .accessibilityIdentifier("live.again")
                }
            }
        } else {
            HStack(spacing: AidenSpacing.xxl) {
                if model.offersCamera {
                    AidenLiveVoiceRoundButton(
                        title: "Camera",
                        systemImage: "camera",
                        isOn: false
                    ) { showsCamera = true }
                    .disabled(!UIImagePickerController.isSourceTypeAvailable(.camera))
                    .accessibilityHint("Shows your computer one photo.")
                    .accessibilityIdentifier("live.camera")
                }
                AidenLiveVoiceRoundButton(
                    title: model.isMuted ? "Unmute" : "Mute",
                    systemImage: model.isMuted ? "mic.slash" : "mic",
                    isOn: model.isMuted
                ) { model.toggleMute() }
                .accessibilityIdentifier("live.mute")
                Button {
                    model.end()
                } label: {
                    Image(systemName: "xmark")
                        .font(.title2.weight(.semibold))
                        .frame(width: 64, height: 64)
                }
                .buttonStyle(AidenSolidFillButtonStyle(tone: .danger, shape: Circle()))
                .accessibilityLabel("End call")
                .accessibilityIdentifier("live.end")
            }
            .frame(maxWidth: .infinity)
            .disabled(!model.phase.isLive)
        }
    }
}

/// The avatar in its two rings; the rings swell with the voice, and stay
/// still under Reduce Motion.
struct AidenLiveVoiceAvatarRings: View {
    let level: Float
    let state: AidenBotAvatarState?
    let size: CGFloat

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.accessibilityReduceMotion) private var systemReduceMotion

    var body: some View {
        let still = reduceMotion || systemReduceMotion
        let swell = still ? 0 : CGFloat(level)
        ZStack {
            Circle()
                .fill(palette.foreground.opacity(0.05))
                .scaleEffect(1 + swell * 0.08)
            Circle()
                .fill(palette.foreground.opacity(0.08))
                .padding(size * 0.11)
                .scaleEffect(1 + swell * 0.05)
            AidenBotSemanticAvatarView(
                avatar: .recipe(AidenBotAvatarRecipe(shape: .orb, color: .sky)),
                name: "Aiden",
                size: size * 0.43,
                state: state
            )
        }
        .frame(width: size, height: size)
        .animation(still ? nil : .easeOut(duration: 0.12), value: level)
        .accessibilityHidden(true)
    }
}

/// The running captions: what the person said, then Aiden's reply. The card
/// hugs short lines; a long reply scrolls inside it, kept on its newest words.
struct AidenLiveVoiceCaptionCard: View {
    let captions: [AidenLiveVoiceCallModel.Caption]
    let maxHeight: CGFloat

    @Environment(\.aidenPalette) private var palette
    @State private var contentHeight: CGFloat = 0

    var body: some View {
        let shown = Array(captions.suffix(2))
        if !shown.isEmpty {
            ScrollView {
                lines(shown)
                    .onGeometryChange(for: CGFloat.self) {
                        $0.size.height
                    } action: {
                        contentHeight = $0
                    }
            }
            .scrollBounceBehavior(.basedOnSize)
            .defaultScrollAnchor(.bottom)
            .frame(height: contentHeight > 0 ? min(contentHeight, maxHeight) : nil)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                AidenSettingsTokens.cardFill(palette),
                in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous)
            )
            .clipShape(RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Captions")
            .accessibilityIdentifier("live.captions")
        }
    }

    private func lines(_ shown: [AidenLiveVoiceCallModel.Caption]) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            ForEach(shown) { caption in
                VStack(alignment: .leading, spacing: 2) {
                    Text(caption.role == .user ? "You" : "Aiden")
                        .aidenType(.sectionCaption)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.secondary)
                    Text(caption.text)
                        .aidenType(caption.role == .user ? .rowValue : .rowTitle)
                        .foregroundStyle(caption.role == .user ? palette.secondary : palette.foreground)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .combine)
            }
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// A round call control: a soft fill at rest, the foreground fill when on.
private struct AidenLiveVoiceRoundButton: View {
    let title: LocalizedStringKey
    let systemImage: String
    let isOn: Bool
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.title2.weight(.medium))
                .foregroundStyle(isOn ? palette.canvas : palette.foreground)
                .frame(width: 64, height: 64)
                .background(isOn ? palette.foreground : palette.foreground.opacity(0.1), in: Circle())
                .opacity(isEnabled ? 1 : 0.4)
                .contentShape(Circle())
        }
        .buttonStyle(AidenLiveVoicePressStyle())
        .accessibilityLabel(title)
        .accessibilityAddTraits(isOn ? .isSelected : [])
    }
}

/// Shrinks a round control a touch while pressed, still under Reduce Motion.
private struct AidenLiveVoicePressStyle: ButtonStyle {
    @Environment(\.aidenReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.94 : 1)
            .animation(reduceMotion ? nil : .snappy(duration: 0.2), value: configuration.isPressed)
    }
}

/// The camera, for one still the computer can see. Gives back JPEG data
/// under the Live frame limit, or nil when the person cancels.
struct AidenLiveVoiceCameraPicker: UIViewControllerRepresentable {
    let onFinish: (Data?) -> Void

    func makeUIViewController(context: Context) -> UIImagePickerController {
        let picker = UIImagePickerController()
        picker.sourceType = .camera
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ controller: UIImagePickerController, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(onFinish: onFinish) }

    final class Coordinator: NSObject, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
        let onFinish: (Data?) -> Void

        init(onFinish: @escaping (Data?) -> Void) {
            self.onFinish = onFinish
        }

        func imagePickerController(
            _ picker: UIImagePickerController,
            didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]
        ) {
            guard let image = info[.originalImage] as? UIImage else { return onFinish(nil) }
            let onFinish = onFinish
            Task { @MainActor in
                // The resize and up to three JPEG encodes run off the main
                // thread; only the result comes back to it.
                let jpeg = await Task.detached(priority: .userInitiated) {
                    AidenLiveVoiceCameraPicker.jpeg(from: image)
                }.value
                onFinish(jpeg)
            }
        }

        func imagePickerControllerDidCancel(_ picker: UIImagePickerController) {
            onFinish(nil)
        }
    }

    /// The still at most 1,024 points on its long side, compressed until it
    /// fits a Live frame.
    nonisolated static func jpeg(from image: UIImage) -> Data? {
        let longSide = max(image.size.width, image.size.height)
        let scale = longSide > 1_024 ? 1_024 / longSide : 1
        let size = CGSize(width: image.size.width * scale, height: image.size.height * scale)
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let resized = UIGraphicsImageRenderer(size: size, format: format).image { _ in
            image.draw(in: CGRect(origin: .zero, size: size))
        }
        for quality in [0.7, 0.5, 0.3] {
            if let data = resized.jpegData(compressionQuality: quality), data.count <= AidenLiveVoiceWire.maxFrameBytes
            {
                return data
            }
        }
        return nil
    }
}
