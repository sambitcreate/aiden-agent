import SwiftUI

/// One item: its words and, once it exists, its state. Back keeps what was
/// typed; only Discard draft or a confirmed save removes it.
struct AidenOpenWorkEditorView: View {
    @Bindable var model: AidenBotOpenWorkModel
    let botName: String

    @Environment(\.dismiss) private var dismiss
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var confirmingDiscard = false
    /// What the page still shows while it leaves, after its draft is gone.
    @State private var last: (draft: AidenOpenWorkDraft, isNew: Bool)?

    private var draft: AidenOpenWorkDraft { model.draft ?? last?.draft ?? AidenOpenWorkDraft() }
    private var isNew: Bool { model.draft == nil ? last?.isNew ?? true : model.baseline == nil }

    var body: some View {
        AidenLargeTitlePage(isNew ? "Add item" : "Edit item") {
            trouble
            AidenSettingsSection("Title") {
                AidenBotFieldRow("What needs doing?", text: binding(\.title), lines: 1...4)
                    .accessibilityLabel("Title")
                    .accessibilityIdentifier("open-work.title")
            }
            .disabled(!model.canEditDraft)
            AidenSettingsSection("Notes") {
                AidenBotFieldRow("What should be kept with this item?", text: binding(\.note), lines: 3...10)
                    .accessibilityLabel("Notes")
                    .accessibilityIdentifier("open-work.note")
            }
            .disabled(!model.canEditDraft)
            if isNew {
                AidenBotPageNote("Adding creates an Open item. Ask \(botName) in chat when you want it to work on the task.")
            } else {
                AidenGroupedCard {
                    AidenSettingsMenuRow(
                        title: "State", selection: state, options: AidenOpenWorkState.allCases, label: { "\($0.title)" }
                    )
                    if draft.state == .waiting {
                        AidenBotFieldRow("What is it waiting for?", text: binding(\.waitingReason), lines: 1...4)
                            .accessibilityLabel("Waiting reason")
                            .transition(.opacity)
                    }
                }
                .disabled(!model.canEditDraft)
            }
            if let validationMessage { AidenBotPageNote(validationMessage) }
            if model.hasChanges {
                AidenDangerTextRow("Discard draft") { confirmingDiscard = true }
                    .disabled(model.isBusy || model.uncertain)
                    .transition(.opacity)
            }
        }
        .aidenAnimation(.settle, value: draft.state)
        .aidenAnimation(.change, value: model.conflict?.revision)
        .aidenAnimation(.change, value: model.addNeedsReview)
        .aidenAnimation(.change, value: model.uncertain)
        .aidenAnimation(.fade, value: model.hasChanges)
        .scrollDismissesKeyboard(.interactively)
        .navigationBarBackButtonHidden(model.isBusy)
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                if model.isBusy {
                    ProgressView().accessibilityLabel("Saving")
                } else {
                    Button("Save") { Task { await model.saveDraft() } }
                        .aidenBotBarButton()
                        .disabled(!model.canSave)
                        .accessibilityIdentifier("open-work.save")
                }
            }
        }
        .onChange(of: model.draft, initial: true) { _, draft in
            if let draft { last = (draft, model.baseline == nil) } else { dismiss() }
        }
        .confirmationDialog("Discard this draft?", isPresented: $confirmingDiscard, titleVisibility: .visible) {
            Button("Discard draft", role: .destructive) { model.discardDraft() }
        }
        .alert("Open work", isPresented: Binding(get: { model.message != nil }, set: { if !$0 { model.message = nil } })) {
            Button("OK", role: .cancel) { model.message = nil }
        } message: {
            Text(model.message ?? "")
        }
    }

    // MARK: What stands in the way

    @ViewBuilder
    private var trouble: some View {
        if !model.canWrite {
            AidenBotPageNote("Connect to your paired computer with Bot write access to save. Your draft is kept.")
        }
        if model.uncertain { AidenOpenWorkPendingSection(model: model) }
        if let conflict = model.conflict {
            AidenSettingsSection(
                "Changed on your computer",
                footer: "Your draft is kept. Review the saved version before using its revision."
            ) {
                AidenSettingsRow(title: "\(conflict.title)", subtitle: conflict.note.isEmpty ? nil : "\(conflict.note)")
                AidenSettingsRow(
                    title: "Saved state", subtitle: conflict.waitingReason.map { "\($0)" },
                    accessory: .value("\(conflict.state.title)")
                )
                AidenSettingsRow(title: "Keep draft and use latest version", action: keepDraft)
                    .disabled(!model.canEditDraft)
            }
            .transition(.opacity)
        }
        if model.addNeedsReview {
            AidenSettingsSection(
                "Open work changed on your computer",
                footer: "Your new item is kept as a draft. Refresh and review the latest work before adding it. \(model.countSummary)."
            ) {
                AidenSettingsRow(title: "Refresh from computer", action: { Task { await model.load() } })
                AidenSettingsRow(title: "Keep draft and use latest list", action: keepDraft)
                    .disabled(!model.canEditDraft)
            }
            .transition(.opacity)
        }
        if model.wasRemoved {
            AidenBotPageNote(
                "This item was removed on your computer. Your draft is kept for reference and can’t recreate that item.",
                tone: .danger
            )
        }
        if let stop = model.baseline?.lastStop, !stop.state.isTerminal { AidenBotPageNote(stop.description) }
    }

    private func keepDraft() {
        haptics?.play(.soft)
        model.useLatestRevision()
    }

    private var validationMessage: String? {
        guard let draft = model.draft else { return nil }
        if draft.state == .waiting, draft.waitingReason.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return "Add a waiting reason before saving."
        }
        if !draft.title.isEmpty, (try? AidenOpenWorkWire.text(draft.title, scalars: 160, bytes: 640)) == nil {
            return "Shorten the title before saving."
        }
        if (try? AidenOpenWorkWire.text(draft.note, scalars: 1000, bytes: 2048, empty: true)) == nil {
            return "Shorten the note before saving."
        }
        if draft.state == .waiting, (try? AidenOpenWorkWire.text(draft.waitingReason, scalars: 160, bytes: 640)) == nil {
            return "Shorten the waiting reason before saving."
        }
        return nil
    }
    private var state: Binding<AidenOpenWorkState> {
        Binding {
            draft.state
        } set: { state in
            guard draft.state != state else { return }
            haptics?.play(.selection)
            model.draft?.state = state
        }
    }

    private func binding<T>(_ keyPath: WritableKeyPath<AidenOpenWorkDraft, T>) -> Binding<T> {
        Binding(get: { draft[keyPath: keyPath] }, set: { model.draft?[keyPath: keyPath] = $0 })
    }
}
