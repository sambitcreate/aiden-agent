import SwiftUI

/// A quiet "Saved to memory: no mushrooms" line with the SD-card mark,
/// between messages. Tapping it opens Profile → Memory. An older Mac doesn't
/// say what was saved, and then the line names no fact.
struct AidenBotMemoryUpdatedCaption: View {
    var texts: [String] = []
    let onOpen: () -> Void

    var body: some View {
        let line = AidenBotTranscriptRow.memoryLine(texts)
        Button(action: onOpen) {
            AidenInlineActionRow(symbol: AidenBotMemorySymbol.name, text: "\(line)")
                .lineLimit(3)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(line)
        .accessibilityAddTraits(.isButton)
        .accessibilityHint("Opens what this Bot remembers")
        .accessibilityIdentifier("bot-memory-updated")
    }
}

/// How a routine the Bot suggested shows, from its answer and whether this
/// phone may give one.
enum AidenBotRoutineProposalPresentation: Equatable {
    /// "Weekly meal plan · Sundays at 9:00 AM" with Turn on, and a close button for Not now.
    case offer
    /// Still waiting for an answer this phone can't give: the card, with no action.
    case readOnly
    /// Answered: a receipt line between messages.
    case receipt(symbol: String, text: String)

    init(_ card: AidenBotRoutineProposalCard, canRespond: Bool) {
        switch card.status {
        case .pending:
            self = canRespond ? .offer : .readOnly
        case .accepted:
            self = .receipt(
                symbol: "calendar.badge.checkmark",
                text: AidenBotSessionCopy.proposalAdded(name: card.name, label: card.label))
        case .dismissed:
            self = .receipt(symbol: "calendar", text: AidenBotSessionCopy.proposalNotAdded(name: card.name))
        }
    }
}

/// A routine the Bot suggested: its name and when it runs, with Turn on and
/// a close button for Not now. Once answered it becomes a receipt line.
struct AidenBotRoutineProposalCardView: View {
    let card: AidenBotRoutineProposalCard
    let canRespond: Bool
    let isBusy: Bool
    let onRespond: (AidenBotRoutineProposalDecision) -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        switch AidenBotRoutineProposalPresentation(card, canRespond: canRespond) {
        case .offer:
            AidenSuggestionCard(
                symbol: Self.symbol,
                title: "\(card.name)",
                detail: "\(card.label)",
                actionTitle: "\(AidenBotSessionCopy.addRoutine)",
                isBusy: isBusy,
                onDismiss: { onRespond(.dismiss) },
                action: { onRespond(.accept) }
            )
            .disabled(isBusy)
        case .readOnly:
            readOnlyCard
        case .receipt(let symbol, let text):
            AidenInlineActionRow(symbol: symbol, text: "\(text)")
        }
    }

    static let symbol = "calendar.badge.clock"

    /// The suggestion's bubble with the reason there's nothing to press.
    private var readOnlyCard: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.m) {
                Image(systemName: Self.symbol)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(card.name)
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                    Text(card.label)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                }
            }
            Text(AidenBotSessionCopy.finishOnMacReadOnly)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(AidenSpacing.l)
        .background(palette.sidebar, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .combine)
    }
}
