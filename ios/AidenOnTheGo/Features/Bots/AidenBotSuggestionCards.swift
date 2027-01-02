import SwiftUI

// Contract revision 61: the Bot session cards a phone that holds
// `bot:settings-changes` or `bot:suggestions` sees, matching the Mac's copy.
// A held settings change shows its whole proposed text and the line diff with
// Apply and Dismiss (Edit happens on the Mac); an applied one is a receipt
// with Undo. Skills, lessons and memory tidy-ups answer through their routes.

/// "Update instructions?" with the full proposed text, or "Instructions
/// updated · Undo" for a change the Bot already made.
struct AidenBotSettingsChangeCardView: View {
    let change: AidenBotSettingsChangeEntry
    var botName: String = "This Bot"
    let canRespond: Bool
    let isBusy: Bool
    let onRespond: (AidenBotSettingsChangeDecision) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        if change.isHeld {
            held
        } else {
            receipt
        }
    }

    private var receiptLabel: String {
        change.fields == [.instructions] ? "Instructions updated" : "Settings updated"
    }

    private var receiptText: String {
        let detail = change.fields == [.instructions] || change.lines.isEmpty ? "" : " · \(change.lines.joined(separator: ", "))"
        switch change.status {
        case .restored: return "\(receiptLabel)\(detail) · Restored"
        case .undoRefused: return "\(receiptLabel)\(detail) · Changed again since, so not undone"
        default: return "\(receiptLabel)\(detail)"
        }
    }

    private var receipt: some View {
        AidenInlineActionRow(
            symbol: "slider.horizontal.3",
            text: "\(receiptText)",
            actionTitle: change.undoable && change.status == .pending && canRespond ? "Undo" : nil,
            isBusy: isBusy,
            action: change.undoable && change.status == .pending && canRespond ? {
                haptics?.play(.soft)
                onRespond(.undo)
            } : nil
        )
    }

    private var heldReason: String {
        switch change.heldReason ?? .notOwner {
        case .notOwner: "\(botName) asked to change its settings in a run you didn’t start."
        case .outsideContent: "\(botName) asked to change its settings after this chat read content from outside it, like a web page or an app’s data."
        case .widens: "\(botName) asked to reach out to you more on its own."
        }
    }

    private var held: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            Label(change.title, systemImage: "slider.horizontal.3")
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .accessibilityAddTraits(.isHeader)
            Text(heldReason)
                .aidenType(.control)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
            let other = change.lines.filter { $0 != "Instructions" }
            if !other.isEmpty {
                Text(other.joined(separator: " · "))
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
            if let instructions = change.instructions {
                Text("Apply replaces \(botName)’s instructions with this text.")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                AidenBotInstructionsDiffView(
                    lines: change.instructionsDiff
                        ?? instructions.components(separatedBy: "\n").map { .init(kind: .same, text: $0) }
                )
            }
            status.padding(.top, AidenSpacing.xs)
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var status: some View {
        switch change.status {
        case .pending:
            if canRespond {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) { heldButtons }
                    VStack(alignment: .leading, spacing: AidenSpacing.s) { heldButtons }
                }
                .disabled(isBusy)
                Text("To edit it first, open this Bot on your computer.")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            } else {
                Text(AidenBotSessionCopy.finishOnMacReadOnly)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
        case .applied:
            Label("Applied", systemImage: "checkmark")
                .aidenType(.control)
                .fontWeight(.semibold)
                .foregroundStyle(palette.successText)
        case .edited:
            Label("Edited and applied on your computer", systemImage: "checkmark")
                .aidenType(.control)
                .foregroundStyle(palette.successText)
        case .dismissed:
            Text("Dismissed").aidenType(.control).foregroundStyle(palette.secondary)
        case .restored:
            Text("Restored").aidenType(.control).foregroundStyle(palette.secondary)
        case .undoRefused:
            Text("Changed again since, so not undone").aidenType(.control).foregroundStyle(palette.secondary)
        }
    }

    @ViewBuilder
    private var heldButtons: some View {
        Button("Dismiss") {
            haptics?.play(.soft)
            onRespond(.dismiss)
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
        Button("Apply") {
            haptics?.play(.success)
            onRespond(.apply)
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
    }
}

/// The proposed instructions, every line readable before Apply, with added and
/// removed lines marked in soft fills and named for VoiceOver.
struct AidenBotInstructionsDiffView: View {
    let lines: [AidenBotSettingsChangeEntry.DiffLine]

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 2) {
                ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                    Text(line.text.isEmpty ? " " : line.text)
                        .font(.footnote)
                        .foregroundStyle(line.kind == .same ? palette.secondary : palette.foreground)
                        .strikethrough(line.kind == .removed)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 6)
                        .background(fill(line.kind), in: RoundedRectangle(cornerRadius: 4, style: .continuous))
                        .accessibilityLabel(accessibilityText(line))
                }
            }
            .padding(6)
        }
        .frame(maxHeight: 192)
        .background(palette.canvas, in: RoundedRectangle(cornerRadius: AidenRadius.code, style: .continuous))
        .accessibilityLabel("Proposed instructions")
    }

    private func fill(_ kind: AidenBotSettingsChangeEntry.DiffLine.Kind) -> Color {
        switch kind {
        case .same: .clear
        case .added: palette.success.opacity(0.16)
        case .removed: palette.danger.opacity(0.14)
        }
    }

    private func accessibilityText(_ line: AidenBotSettingsChangeEntry.DiffLine) -> String {
        switch line.kind {
        case .same: line.text
        case .added: "Added: \(line.text)"
        case .removed: "Removed: \(line.text)"
        }
    }
}

/// "Add a skill?" with what would load. One whose preview is cut short can
/// only be put off here; the Mac shows it whole.
struct AidenBotSkillProposalCardView: View {
    let proposal: AidenBotSkillProposalEntry
    let canRespond: Bool
    let isBusy: Bool
    let onRespond: (AidenBotSkillProposalDecision) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        switch proposal.status {
        case .added:
            AidenInlineActionRow(symbol: "checkmark", text: "Added skill: \(proposal.name)")
        case .dismissed:
            AidenInlineActionRow(symbol: "sparkles", text: "Not added: \(proposal.name)")
        case .pending:
            card
        }
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            Label(proposal.update ? "Update a skill?" : "Add a skill?", systemImage: "sparkles")
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .accessibilityAddTraits(.isHeader)
            Text("\(proposal.name) · \(proposal.description)")
                .aidenType(.control)
                .foregroundStyle(palette.foreground)
                .fixedSize(horizontal: false, vertical: true)
            if let reason = proposal.reason {
                Text(reason)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
            AidenApprovalFoldingText(text: proposal.preview, font: .footnote.monospaced(), accessibilityLabel: "What would load")
                .padding(AidenSpacing.m)
                .background(palette.canvas, in: RoundedRectangle(cornerRadius: AidenRadius.code, style: .continuous))
            if proposal.previewTruncated {
                Label("This skill is too long to review here. Add it on your computer.", systemImage: "desktopcomputer")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if canRespond {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) { cardButtons }
                    VStack(alignment: .leading, spacing: AidenSpacing.s) { cardButtons }
                }
                .disabled(isBusy)
                .padding(.top, AidenSpacing.xs)
            }
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var cardButtons: some View {
        Button(AidenBotSessionCopy.notNow) {
            haptics?.play(.soft)
            onRespond(.dismiss)
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
        if proposal.canAddHere {
            Button(proposal.update ? "Update" : "Add") {
                haptics?.play(.success)
                onRespond(.add)
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
        }
    }
}

/// A lesson from a routine's runs (Keep / Not now), or a Learned line with Undo.
struct AidenBotLessonCardView: View {
    let lesson: AidenBotLessonEntry
    let canRespond: Bool
    let isBusy: Bool
    let onRespond: (AidenBotLessonDecision) -> Void
    let onUndo: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        switch (lesson.kind, lesson.status) {
        case (.proposal, .pending):
            card
        case (.learned, .active):
            AidenInlineActionRow(
                symbol: "lightbulb",
                text: "Learned: \(lesson.text)",
                actionTitle: canRespond ? "Undo" : nil,
                isBusy: isBusy,
                action: canRespond ? {
                    haptics?.play(.soft)
                    onUndo()
                } : nil
            )
        case (.learned, _):
            AidenInlineActionRow(symbol: "lightbulb", text: "Learned: \(lesson.text) (undone)")
        case (.proposal, .active):
            AidenInlineActionRow(symbol: "checkmark", text: "Added lesson: \(lesson.text)")
        case (.proposal, _):
            AidenInlineActionRow(symbol: "lightbulb", text: "Not added: \(lesson.text)")
        }
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            Label(lesson.routineName.map { "I learned something about \($0)" } ?? "I learned something", systemImage: "lightbulb")
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .accessibilityAddTraits(.isHeader)
            Text(lesson.text)
                .aidenType(.control)
                .foregroundStyle(palette.foreground)
                .fixedSize(horizontal: false, vertical: true)
            if let runs = lesson.runs, runs > 0 {
                Text("Based on \(runs) recent run\(runs == 1 ? "" : "s")")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
            if canRespond {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) { cardButtons }
                    VStack(alignment: .leading, spacing: AidenSpacing.s) { cardButtons }
                }
                .disabled(isBusy)
                .padding(.top, AidenSpacing.xs)
            }
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var cardButtons: some View {
        Button(AidenBotSessionCopy.notNow) {
            haptics?.play(.soft)
            onRespond(.dismiss)
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
        Button("Add") {
            haptics?.play(.success)
            onRespond(.keep)
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
    }
}

/// "Tidied memory · Undo", and "(undone)" once undone.
struct AidenBotMemoryTidyLine: View {
    let tidy: AidenBotMemoryTidyEntry
    let canUndo: Bool
    let onUndo: () -> Void

    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        AidenInlineActionRow(
            symbol: "sdcard",
            text: tidy.changeId == nil ? "Tidied memory (undone)" : "Tidied memory",
            actionTitle: tidy.changeId != nil && canUndo ? "Undo" : nil,
            action: tidy.changeId != nil && canUndo ? {
                haptics?.play(.soft)
                onUndo()
            } : nil
        )
    }
}
