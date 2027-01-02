import SwiftUI

/// A card that asks the person to decide: an approval, a hand-off, a
/// suggestion. A title, what it means, an optional detail (the command, the
/// change) and its actions, at most one of them primary. It names itself in
/// words, so it carries no icon, and it never draws an outline.
///
/// Give the actions `AidenCapsuleButtonStyle(kind:fullWidth: true)`. They sit
/// side by side, or stack in the same order where they don't fit.
struct AidenDecisionCard<Detail: View, Actions: View>: View {
    let title: String
    let message: String?
    let detail: () -> Detail
    let actions: () -> Actions

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    init(
        title: String,
        message: String? = nil,
        @ViewBuilder detail: @escaping () -> Detail,
        @ViewBuilder actions: @escaping () -> Actions
    ) {
        self.title = title
        self.message = message
        self.detail = detail
        self.actions = actions
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.l) {
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                Text(verbatim: title)
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .accessibilityAddTraits(.isHeader)
                if let message {
                    Text(verbatim: message)
                        .aidenType(.control)
                        .foregroundStyle(palette.secondary)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            detail()
            if dynamicTypeSize.isAccessibilitySize {
                VStack(spacing: AidenSpacing.s) { actions() }
            } else {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) { actions() }
                    VStack(spacing: AidenSpacing.s) { actions() }
                }
            }
        }
        .padding(AidenSpacing.xl)
        .background(
            AidenSettingsTokens.cardFill(palette),
            in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous)
        )
        .accessibilityElement(children: .contain)
    }
}

extension AidenDecisionCard where Detail == EmptyView {
    init(title: String, message: String? = nil, @ViewBuilder actions: @escaping () -> Actions) {
        self.init(title: title, message: message, detail: { EmptyView() }, actions: actions)
    }
}

/// A form field: its label above, the field on a card fill, and what is wrong
/// with it under it. The caller passes its own `TextField` with its focus,
/// keyboard and submit modifiers, and a `prompt` in the palette's secondary ink,
/// because the system's own is too faint on a card. That field's title is what
/// VoiceOver reads, so the label drawn here is hidden from it.
struct AidenLabeledField<Field: View>: View {
    let label: LocalizedStringKey
    let error: String?
    let field: () -> Field
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    init(_ label: LocalizedStringKey, error: String? = nil, @ViewBuilder field: @escaping () -> Field) {
        self.label = label
        self.error = error
        self.field = field
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            Text(label)
                .aidenType(.control)
                .foregroundStyle(palette.secondary)
                .padding(.horizontal, AidenSpacing.xs)
                .accessibilityHidden(true)
            field()
                .aidenType(.rowTitle)
                .foregroundStyle(palette.foreground)
                .padding(.horizontal, AidenSpacing.l)
                .padding(.vertical, AidenSpacing.m)
                .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.rowMinHeight, alignment: .leading)
                .background(
                    AidenSettingsTokens.cardFill(palette),
                    in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous)
                )
            if let error {
                Text(verbatim: error)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.dangerText)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, AidenSpacing.xs)
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
        }
        .aidenAnimation(.change, value: error)
    }
}
