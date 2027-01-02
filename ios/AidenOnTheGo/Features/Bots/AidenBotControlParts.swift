import SwiftUI

// What a Bot's Watches, Open work and Routines pages share.

/// A change the computer confirmed. The page usually shows what changed, so
/// this is only felt, and said by VoiceOver; words that show nowhere else stay
/// on the page until the next change.
struct AidenBotConfirmation: Equatable {
    let words: String
    /// Nil when the confirmation came by itself, with nobody having just asked.
    let haptic: AidenHapticEvent?
    var showsWords = false
    /// Two alike in a row are still two.
    let id = UUID()
}

private struct AidenBotControlFeedback: ViewModifier {
    let problem: String?
    let confirmation: AidenBotConfirmation?
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    func body(content: Content) -> some View {
        content
            .aidenHaptic(.error, trigger: problem)
            .onChange(of: confirmation) { _, landed in
                guard let landed else { return }
                if let haptic = landed.haptic { haptics?.play(haptic) }
                AccessibilityNotification.Announcement(landed.words).post()
            }
    }
}

extension View {
    /// Plays what a change came to once. It goes on the page that owns the
    /// model, not on the pages and sheets over it.
    func aidenBotControlFeedback(problem: String?, confirmation: AidenBotConfirmation?) -> some View {
        modifier(AidenBotControlFeedback(problem: problem, confirmation: confirmation))
    }
}

/// Plain words between cards.
struct AidenBotPageNote: View {
    let text: String
    var tone: AidenStatusTone = .neutral
    @Environment(\.aidenPalette) private var palette

    init(_ text: String, tone: AidenStatusTone = .neutral) {
        self.text = text
        self.tone = tone
    }

    var body: some View {
        Text(verbatim: text)
            .aidenType(.footnote)
            .foregroundStyle(Color(aidenHex: tone.textHex(palette)))
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// A list that couldn't be read: on its own in place of the list, or as one
/// line over what was read before.
struct AidenBotPageTrouble: View {
    let text: String
    let isAlone: Bool
    let retry: () -> Void

    var body: some View {
        if isAlone {
            AidenPlainNotice("\(text)") {
                Button("Try Again", action: retry).buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            }
            .padding(.top, AidenSpacing.xxxl)
        } else {
            AidenBotPageNote(text, tone: .danger)
        }
    }
}

/// A request whose answer never came: what it holds up, and the two ways on.
struct AidenBotPendingCard: View {
    let title: LocalizedStringKey
    let detail: LocalizedStringKey
    let checkTitle: LocalizedStringKey
    let retryTitle: LocalizedStringKey
    let canRetry: Bool
    let check: () -> Void
    let retry: () -> Void

    var body: some View {
        AidenSettingsSection(title, footer: detail) {
            AidenSettingsRow(title: checkTitle, action: check)
            AidenSettingsRow(title: retryTitle, action: retry)
                .disabled(!canRetry)
        }
        .transition(.opacity)
    }
}

/// A text field as a card's row. It grows where `lines` allows, and at the
/// largest text sizes, where a line holds a word or two.
struct AidenBotFieldRow: View {
    let prompt: LocalizedStringKey
    @Binding var text: String
    var lines: ClosedRange<Int> = 1...1
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    init(_ prompt: LocalizedStringKey, text: Binding<String>, lines: ClosedRange<Int> = 1...1) {
        self.prompt = prompt
        _text = text
        self.lines = lines
    }

    private var grows: Bool { lines.upperBound > 1 || dynamicTypeSize.isAccessibilitySize }

    var body: some View {
        TextField(prompt, text: $text, axis: grows ? .vertical : .horizontal)
            // The prompt stops naming the field once there are words in it.
            .accessibilityLabel(prompt)
            .aidenType(.rowTitle)
            .foregroundStyle(palette.foreground)
            .lineLimit(grows ? lines.lowerBound...max(lines.upperBound, 4) : 1...1)
            .padding(.vertical, AidenSpacing.l)
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .aidenSeparatorInset(hasIcon: false)
    }
}

/// A page's rows while its first read runs.
struct AidenBotRowsSkeleton: View {
    let label: LocalizedStringKey

    var body: some View {
        AidenGroupedCard {
            AidenSkeletonRow(showsIcon: false)
            AidenSkeletonRow(showsIcon: false, titleWidth: 0.4)
            AidenSkeletonRow(showsIcon: false, titleWidth: 0.5)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(label)
    }
}

private struct AidenBotListCardRow: ViewModifier {
    let isLast: Bool

    @Environment(\.aidenPalette) private var palette
    @Environment(\.displayScale) private var displayScale

    func body(content: Content) -> some View {
        content
            .frame(minHeight: AidenSettingsTokens.rowMinHeight - 2 * AidenSpacing.xs)
            .listRowInsets(EdgeInsets(
                top: AidenSpacing.xs, leading: AidenSettingsTokens.rowHPadding,
                bottom: AidenSpacing.xs, trailing: AidenSettingsTokens.rowHPadding
            ))
            .listRowBackground(
                AidenSettingsTokens.cardFill(palette).overlay(alignment: .bottom) {
                    if !isLast {
                        AidenSettingsTokens.separator(palette)
                            .frame(height: 1 / displayScale)
                            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                    }
                }
            )
            .listRowSeparator(.hidden)
    }
}

/// The caption over a long list's section, placed as a grouped card's.
struct AidenBotListCaption: View {
    private let text: Text

    @Environment(\.aidenPalette) private var palette

    init(_ title: LocalizedStringKey) { text = Text(title) }
    init(verbatim title: String) { text = Text(verbatim: title) }

    var body: some View {
        text
            .aidenType(.sectionCaption)
            .foregroundStyle(palette.secondary)
            .textCase(nil)
            .listRowInsets(EdgeInsets(
                top: AidenSpacing.s, leading: AidenSettingsTokens.captionHPadding,
                bottom: AidenSpacing.s, trailing: AidenSettingsTokens.captionHPadding
            ))
    }
}

extension View {
    /// A long list's row, drawn as a grouped card's: a hairline under each but the section's last.
    func aidenBotListCardRow(isLast: Bool) -> some View { modifier(AidenBotListCardRow(isLast: isLast)) }
}
