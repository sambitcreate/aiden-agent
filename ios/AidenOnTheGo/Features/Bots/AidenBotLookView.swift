import SwiftUI

/// Edit → Look: the Bot's face, large, over the colours and shapes it can take
/// and the photo it can wear instead. A colour or shape applies as it's tapped.
struct AidenBotLookView<Photo: View>: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let machine: String?
    let detail: AidenBotDetail
    let avatarModel: AidenBotGeneratedAvatarModel?
    let canWrite: Bool
    let onChoose: (AidenBotCharacterDraft) -> Void
    /// The card that changes its photo.
    @ViewBuilder let photo: () -> Photo

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    private static var faceSize: CGFloat { 120 }

    private var draft: AidenBotCharacterDraft { AidenBotCharacterDraft(avatar: detail.avatar.semantic) }

    var body: some View {
        AidenLargeTitlePage("Look") {
            face
            if avatarModel?.hasCandidate == true {
                candidateActions
            } else {
                VStack(spacing: AidenSpacing.l) {
                    AidenBotCharacterCards(draft: draft, isEnabled: canWrite, onChange: onChoose)
                    AidenSettingsSection(footer: footer) {
                        AidenSettingsRow(title: "Start again", action: {
                            var next = draft
                            next.reset()
                            haptics?.play(.selection)
                            onChoose(next)
                        })
                        .disabled(!canWrite || draft.isDefault)
                    }
                }
                photo()
                    .disabled(!canWrite || avatarModel == nil || avatarModel?.isBusy == true)
            }
        }
        .aidenAnimation(.change, value: avatarModel?.hasCandidate)
        .aidenHaptic(.error, trigger: avatarModel?.errorMessage)
    }

    private var footer: LocalizedStringKey {
        detail.avatar.asset == nil
            ? "\(detail.name) looks like this everywhere."
            : "\(detail.name) looks like this when its photo is taken off."
    }

    private var face: some View {
        VStack(spacing: AidenSpacing.m) {
            ZStack {
                if let image = avatarModel?.candidateImage {
                    Image(uiImage: image)
                        .resizable()
                        .scaledToFill()
                        .frame(width: Self.faceSize, height: Self.faceSize)
                        .clipShape(Circle())
                        .accessibilityLabel("New photo preview")
                        .transition(arrival)
                } else {
                    AidenBotCanonicalAvatarView(
                        coordinator: coordinator,
                        machine: machine,
                        botID: detail.id,
                        avatar: detail.avatar,
                        name: detail.name,
                        size: Self.faceSize,
                        isDecorative: false
                    )
                    // Each look is a new face, so the old one fades under it.
                    .id("\(draft.shape.rawValue) \(draft.color.rawValue)")
                    .transition(arrival)
                }
            }
            .frame(width: Self.faceSize, height: Self.faceSize)
            .aidenAnimation(.change, value: detail.avatar.semantic)
            if avatarModel?.isBusy == true {
                // The photo is on its way: a shimmer, never a spinner (R15).
                AidenBotSkeletonBlock(width: 112, height: 6, radius: 3, reduceMotion: reduceMotion)
                    .accessibilityElement()
                    .accessibilityLabel("Saving photo")
            }
            if let message = avatarModel?.errorMessage {
                Text(verbatim: message)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.dangerText)
                    .multilineTextAlignment(.center)
            }
        }
        .frame(maxWidth: .infinity)
    }

    private var arrival: AnyTransition {
        reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 0.94))
    }

    private var candidateActions: some View {
        HStack(spacing: AidenSpacing.s) {
            Button("Cancel") { avatarModel?.cancelCandidate() }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
            Button("Use This Photo") {
                Task {
                    await avatarModel?.useCandidate()
                    if let avatarModel, avatarModel.errorMessage == nil, !avatarModel.hasCandidate { haptics?.play(.success) }
                }
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
            .disabled(avatarModel?.canUseCandidate != true)
        }
    }
}
