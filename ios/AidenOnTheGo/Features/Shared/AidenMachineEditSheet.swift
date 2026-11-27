import SwiftUI

/// The name field of a computer's edit sheet: what Save would send, and
/// whether there's anything to save.
struct AidenMachineNameDraft: Equatable, Sendable {
    static let maxLength = 64

    let original: String
    var text: String

    init(original: String) {
        self.original = original
        text = original
    }

    /// The name with the space around it trimmed and runs of space inside it
    /// collapsed, as it would be saved.
    var normalized: String {
        text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }

    var isTooLong: Bool { normalized.count > Self.maxLength }

    /// A name that isn't empty, fits, and differs from the one it started as.
    var canSave: Bool {
        let name = normalized
        return !name.isEmpty && !isTooLong && name != original
    }
}

/// A computer's edit sheet: its name, whether it shows in the Inbox, and
/// Forget behind a confirm card. The caller saves optimistically and closes
/// the sheet; this view only collects the choice.
struct AidenMachineEditSheet: View {
    let symbol: String
    let originalName: String
    @Binding var hiddenFromInbox: Bool
    let onSave: (String) -> Void
    let onForget: () -> Void
    let onCancel: () -> Void

    @Environment(\.aidenPalette) private var palette
    @State private var draft: AidenMachineNameDraft
    @State private var confirmingForget = false

    init(
        symbol: String = "desktopcomputer",
        name: String,
        hiddenFromInbox: Binding<Bool>,
        onSave: @escaping (String) -> Void,
        onForget: @escaping () -> Void,
        onCancel: @escaping () -> Void
    ) {
        self.symbol = symbol
        originalName = name
        _hiddenFromInbox = hiddenFromInbox
        self.onSave = onSave
        self.onForget = onForget
        self.onCancel = onCancel
        _draft = State(initialValue: AidenMachineNameDraft(original: name))
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: AidenSpacing.xxl) {
                    Image(systemName: symbol)
                        .font(.system(size: 44, weight: .regular))
                        .foregroundStyle(palette.secondary)
                        .frame(maxWidth: .infinity)
                        .padding(.top, AidenSpacing.l)
                        .accessibilityHidden(true)
                    AidenSettingsSection("Name", footer: draft.isTooLong ? "Use \(AidenMachineNameDraft.maxLength) characters or fewer." : nil) {
                        TextField("Computer name", text: $draft.text)
                            .aidenType(.rowValue)
                            .foregroundStyle(palette.foreground)
                            .textInputAutocapitalization(.words)
                            .submitLabel(.done)
                            .onSubmit(save)
                            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                            .frame(minHeight: AidenSettingsTokens.rowMinHeight)
                    }
                    AidenSettingsSection(footer: "Its chats still show in Chats; approvals and questions from it skip the Inbox.") {
                        AidenSettingsRow(icon: "tray", title: "Hide from Inbox", accessory: .toggle($hiddenFromInbox))
                    }
                    Button { confirmingForget = true } label: { Text("Forget this computer") }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .softDanger, fullWidth: true))
                }
                .padding(.horizontal, AidenSpacing.l)
                .padding(.bottom, AidenSpacing.xxl)
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .frame(maxWidth: .infinity)
            }
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            .navigationTitle("Edit Computer")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel", action: onCancel) }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save", action: save)
                        .fontWeight(.semibold)
                        .disabled(!draft.canSave)
                }
            }
        }
        .aidenConfirmOverlay(isPresented: confirmingForget, onDismiss: { confirmingForget = false }) {
            AidenConfirmCard(
                title: "Forget \(originalName)?",
                message: "This phone stops reaching it. Pair it again to bring it back.",
                confirmTitle: "Forget",
                onCancel: { confirmingForget = false },
                onConfirm: {
                    confirmingForget = false
                    onForget()
                }
            )
        }
    }

    private func save() {
        guard draft.canSave else { return }
        onSave(draft.normalized)
    }
}

#Preview("Edit computer") {
    @Previewable @State var hidden = false
    AidenMachineEditSheet(name: "Studio Mac", hiddenFromInbox: $hidden, onSave: { _ in }, onForget: {}, onCancel: {})
}
