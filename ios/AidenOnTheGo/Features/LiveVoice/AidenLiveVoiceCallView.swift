import SwiftUI
import UIKit

/// A Live voice call, full screen: bars that follow the voice, what was said
/// under them, and Camera, Mute and End at the bottom. The call starts when
/// this opens from the Live button and ends when it closes, or when Aiden
/// leaves the screen.
struct AidenLiveVoiceCallView: View {
    let model: AidenLiveVoiceCallModel

    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        VStack(spacing: 0) {
            AidenLiveVoiceTopBar(model: model)
            AidenLiveVoiceStage(model: model)
            AidenLiveVoiceControls(model: model)
        }
        // A step darker than the canvas where that is white, so the round
        // buttons and the cards keep an edge in every theme.
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .task {
            if model.phase == .idle { model.start() }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .background { model.endForBackground() }
        }
        .onChange(of: model.phase) { _, phase in
            // The person's own hang-up closes the screen; anything else stays to say why,
            // and says it aloud too, since the call's audio has just gone quiet.
            // The microphone is closed by now, so either can be felt.
            switch phase {
            case .ended(message: nil):
                haptics?.play(.actionStopped)
                dismiss()
            case .ended(message: let message?):
                haptics?.play(.warning)
                AccessibilityNotification.Announcement(message).post()
            default: break
            }
        }
        .onChange(of: model.isPausedBySystem) { _, paused in
            guard model.phase.isLive else { return }
            AccessibilityNotification.Announcement(
                paused ? String(localized: "Call paused while another call uses audio") : String(localized: "Call resumed")
            ).post()
        }
        .onDisappear { model.end() }
        .sheet(item: Binding { model.cameraPresentation } set: { if $0 == nil { model.closeCamera() } }) { presentation in
            AidenLiveVoiceCameraPicker { model.closeCamera(with: $0, for: presentation) }
                .ignoresSafeArea()
        }
        // A container, so the screen's id doesn't replace its controls' own.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("live.call")
    }
}

private struct AidenLiveVoiceTopBar: View {
    let model: AidenLiveVoiceCallModel

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @State private var showsAbout = false

    var body: some View {
        let isLive = model.phase.isLive
        AidenPageHeader {
            Button {
                // Hanging up closes the screen.
                if isLive { model.end() } else { dismiss() }
            } label: {
                // Not a chevron, which would promise that the call goes on.
                Label(isLive ? "Close and end call" : "Close", systemImage: "xmark")
            }
            .accessibilityHint(isLive ? "Ends the call and goes back." : "")
            .accessibilityInputLabels(["Close"])
            .accessibilityIdentifier("live.close")
        } trailing: {
            Button {
                showsAbout = true
            } label: {
                Label("About Live calls", systemImage: "info.circle")
            }
            .accessibilityIdentifier("live.about")
            .popover(isPresented: $showsAbout) {
                Text("Your computer holds this call with its own Google account. Your voice goes to it and its replies come back here. Nothing from the call is saved to a chat.")
                    .aidenType(.rowValue)
                    .foregroundStyle(palette.foreground)
                    .padding(AidenSpacing.l)
                    .frame(idealWidth: 300)
                    .fixedSize(horizontal: false, vertical: true)
                    .presentationCompactAdaptation(.popover)
            }
        }
    }
}

/// The voice, who it is, and what was said. Everything here keeps its place as
/// captions come and go. Where the largest text or a long reason doesn't fit,
/// it scrolls, newest at the bottom, and the bar and the controls stay.
private struct AidenLiveVoiceStage: View {
    let model: AidenLiveVoiceCallModel

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var height: CGFloat = 0

    var body: some View {
        // A phone on its side is too short for both.
        let sideBySide = verticalSizeClass == .compact
        let layout = sideBySide
            ? AnyLayout(HStackLayout(spacing: AidenSpacing.xxl))
            : AnyLayout(VStackLayout(spacing: AidenSpacing.xxl * 2))
        ScrollView {
            layout {
                VStack(spacing: AidenSpacing.xxxl) {
                    AidenLiveVoiceLevel(model: model, maxHeight: barsHeight(sideBySide: sideBySide))
                    AidenLiveVoiceWords(model: model)
                }
                .frame(maxWidth: .infinity)
                AidenLiveVoiceCaptions(
                    captions: Array(model.captions.suffix(2)),
                    height: captionsHeight(sideBySide: sideBySide)
                )
            }
            .padding(.horizontal, AidenSpacing.xxxl)
            .frame(maxWidth: AidenSettingsTokens.readableWidth)
            .frame(maxWidth: .infinity, minHeight: height)
        }
        .scrollBounceBehavior(.basedOnSize)
        .defaultScrollAnchor(.bottom)
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
    }

    private func barsHeight(sideBySide: Bool) -> CGFloat {
        let most: CGFloat = dynamicTypeSize.isAccessibilitySize ? 72 : 120
        return height > 0 ? min(most, height * (sideBySide ? 0.4 : 0.22)) : most
    }

    private func captionsHeight(sideBySide: Bool) -> CGFloat {
        guard height > 0 else { return 200 }
        return sideBySide ? max(height - AidenSpacing.l, 0) : max(120, height * 0.38)
    }
}

/// Reads the level in a body of its own: a level comes many times a second and
/// redraws the bars alone.
private struct AidenLiveVoiceLevel: View {
    let model: AidenLiveVoiceCallModel
    let maxHeight: CGFloat

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        AidenLiveVoiceBars(
            levels: model.levels,
            maxHeight: maxHeight,
            tint: model.isHearable ? palette.foreground : palette.secondary
        )
    }
}

private struct AidenLiveVoiceWords: View {
    let model: AidenLiveVoiceCallModel

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    var body: some View {
        let reason = model.endedReason
        VStack(spacing: AidenSpacing.xs) {
            Text(reason == nil ? "Aiden" : "Call ended")
                .aidenType(.pageTitle)
                .foregroundStyle(palette.foreground)
                .contentTransition(.opacity)
                .aidenAnimation(.change, value: reason == nil)
                .accessibilityAddTraits(.isHeader)
            ZStack(alignment: .top) {
                // Large text wraps the computer's name. Its room is kept, so
                // the name and the captions don't shift with each turn.
                line(model.connectingLine).hidden()
                line(model.listeningLine).hidden()
                line(model.statusLine)
                    // A whole sentence crossfades; rolling its letters would be
                    // busy. The screen is leaving when the person hangs up.
                    .contentTransition(.opacity)
                    .animation(
                        model.phase == .ended(message: nil) ? nil : AidenMotion.change.animation(reduceMotion: reduceMotion),
                        value: model.statusLine
                    )
                    .accessibilityIdentifier(reason == nil ? "live.status" : "live.endedMessage")
            }
        }
        .multilineTextAlignment(.center)
    }

    private func line(_ words: String) -> some View {
        Text(words)
            .aidenType(.sectionCaption)
            .foregroundStyle(palette.secondary)
            .fixedSize(horizontal: false, vertical: true)
    }
}

/// The last thing each side said: the person's words quiet, Aiden's in ink. A
/// long reply scrolls in place, kept on its newest words.
private struct AidenLiveVoiceCaptions: View {
    let captions: [AidenLiveVoiceCallModel.Caption]
    let height: CGFloat

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var hidden = HiddenEdges()

    private struct HiddenEdges: Equatable {
        var top = false
        var bottom = false
    }

    var body: some View {
        ScrollView {
            VStack(spacing: AidenSpacing.m) {
                ForEach(captions) { caption in
                    Text(caption.text)
                        .aidenType(.rowTitle)
                        .lineSpacing(AidenSpacing.xs)
                        .foregroundStyle(caption.role == .user ? palette.secondary : palette.foreground)
                        .multilineTextAlignment(.center)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity)
                        .accessibilityLabel(
                            caption.role == .user ? Text("You said: \(caption.text)") : Text("Aiden said: \(caption.text)")
                        )
                        .transition(.aidenArrive(reduceMotion: reduceMotion))
                }
            }
            // Only a line coming or going moves. Words landing in one don't.
            .aidenAnimation(.change, value: captions.map(\.id))
            // Short words start at the top of a page that is always full, so
            // the scroll is at its end already when they outgrow it.
            .frame(maxWidth: .infinity, minHeight: height, alignment: .top)
        }
        .frame(height: height)
        .scrollIndicators(.hidden)
        .scrollBounceBehavior(.basedOnSize)
        .defaultScrollAnchor(.bottom)
        .onScrollGeometryChange(for: HiddenEdges.self) { scroll in
            HiddenEdges(
                top: scroll.contentOffset.y > 1,
                bottom: scroll.contentOffset.y + scroll.containerSize.height < scroll.contentSize.height - 1
            )
        } action: { _, edges in hidden = edges }
        .mask {
            VStack(spacing: 0) {
                fade(from: hidden.top ? .clear : .black, to: .black)
                Rectangle()
                fade(from: .black, to: hidden.bottom ? .clear : .black)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Captions")
        .accessibilityIdentifier("live.captions")
    }

    private func fade(from top: Color, to bottom: Color) -> some View {
        LinearGradient(colors: [top, bottom], startPoint: .top, endPoint: .bottom)
            .frame(height: AidenSpacing.xxl)
    }
}

/// Camera, Mute and End, or Close and Call again once the call has ended by
/// itself. Each set takes the other's place without moving what's above.
private struct AidenLiveVoiceControls: View {
    let model: AidenLiveVoiceCallModel

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        let hasEnded = model.endedReason != nil
        // One set is gone before the other shows, so they never mix.
        let leave = AidenMotion.fade.animation(reduceMotion: reduceMotion)
        let arrive = leave?.delay(0.14)
        ZStack {
            callControls
                .opacity(hasEnded ? 0 : 1)
                .animation(hasEnded ? leave : arrive, value: hasEnded)
                .disabled(hasEnded)
                .accessibilityHidden(hasEnded)
            if hasEnded {
                HStack(spacing: AidenSpacing.m) {
                    Button("Close") { dismiss() }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                        .accessibilityIdentifier("live.ended.close")
                    Button("Call again") {
                        // The button is still there for the second tap of a
                        // double tap. Felt at once, since the microphone opens
                        // a moment later and quiets haptics.
                        if model.start() { haptics?.play(.actionStarted) }
                    }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                    .accessibilityIdentifier("live.again")
                }
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .transition(.asymmetric(insertion: .opacity.animation(arrive), removal: .opacity.animation(leave)))
            }
        }
        .aidenAnimation(.fade, value: hasEnded)
        .frame(maxWidth: .infinity)
        .padding(.horizontal, AidenSpacing.l)
        .padding(.vertical, AidenSpacing.m)
    }

    private var callControls: some View {
        HStack(alignment: .top, spacing: AidenSpacing.l) {
            if model.mayOfferCamera {
                AidenLiveVoiceRoundButton(title: "Camera", systemImage: "camera") { model.openCamera() }
                    .disabled(!model.offersCamera || !UIImagePickerController.isSourceTypeAvailable(.camera))
                    .accessibilityHint("Shows your computer one photo.")
                    .accessibilityIdentifier("live.camera")
                    .transition(.opacity)
            }
            AidenLiveVoiceRoundButton(
                title: model.isMuted ? "Unmute" : "Mute",
                systemImage: model.isMuted ? "mic.slash" : "mic",
                isOn: model.isMuted
            ) { model.toggleMute() }
                .accessibilityIdentifier("live.mute")
            AidenLiveVoiceRoundButton(title: "End", systemImage: "phone.down.fill", isDanger: true) { model.end() }
                .accessibilityLabel("End call")
                .accessibilityInputLabels(["End", "End call"])
                .accessibilityIdentifier("live.end")
        }
        .aidenAnimation(.change, value: model.mayOfferCamera)
        // Like a bar, the controls keep their size, and a held press shows one large.
        .dynamicTypeSize(...DynamicTypeSize.xxLarge)
    }
}

/// A round call control with its name under it. `isOn` fills it with ink.
private struct AidenLiveVoiceRoundButton: View {
    let title: LocalizedStringKey
    let systemImage: String
    var isOn = false
    var isDanger = false
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    private static let circle: CGFloat = 64
    /// As wide as the longest name, so swapping Mute for Unmute moves nothing.
    private static let width: CGFloat = 84

    var body: some View {
        Button(action: action) {
            VStack(spacing: AidenSpacing.s) {
                Image(systemName: systemImage)
                    .font(.system(size: 24, weight: .medium))
                    .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                    .foregroundStyle(ink)
                    .frame(width: Self.circle, height: Self.circle)
                    .background(fill, in: Circle())
                Text(title)
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
                    .aidenValueTransition()
            }
            .frame(width: Self.width)
            .contentShape(Rectangle())
            .aidenAnimation(.choose, value: isOn)
        }
        .buttonStyle(AidenPressStyle(scale: 0.94))
        .accessibilityLabel(title)
        .accessibilityAddTraits(isOn ? .isSelected : [])
        .accessibilityShowsLargeContentViewer { Label(title, systemImage: systemImage) }
    }

    private var ink: Color {
        if isDanger { return Color(aidenHex: palette.solidFill(.danger).contentHex) }
        return isOn ? AidenSettingsTokens.pageBackground(palette) : palette.foreground
    }

    private var fill: Color {
        if isDanger { return Color(aidenHex: palette.solidFill(.danger).fillHex) }
        return isOn ? palette.foreground : AidenSettingsTokens.cardFill(palette)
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

        func imagePickerController(_ picker: UIImagePickerController, didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]) {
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
            if let data = resized.jpegData(compressionQuality: quality), data.count <= AidenLiveVoiceWire.maxFrameBytes {
                return data
            }
        }
        return nil
    }
}
