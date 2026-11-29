import SwiftUI

/// A computer's symbol and colour on this phone.
struct AidenMachineLook: Equatable, Sendable {
    var symbol: AidenMachineSymbol
    var color: AidenMachineColor
}

/// What a computer's edit sheet holds: the name being typed and, where the
/// sheet offers them, the symbol and colour. It says what Save would send and
/// whether there's anything to save.
struct AidenMachineEditDraft: Equatable, Sendable {
    static let maxLength = 40

    let originalName: String
    /// The computer's own name. With one, a blank field means "use it".
    let ownName: String?
    let originalLook: AidenMachineLook?
    var text: String
    var look: AidenMachineLook?

    init(name: String, ownName: String? = nil, look: AidenMachineLook? = nil) {
        originalName = name
        self.ownName = ownName
        originalLook = look
        self.look = look
        // A computer still on its own name starts blank, with that name as the prompt.
        text = ownName == name ? "" : name
    }

    /// The name with the space around it trimmed and runs of space inside it
    /// collapsed, as it would be saved.
    var normalized: String {
        text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }

    var isTooLong: Bool { normalized.count > Self.maxLength }

    /// The name Save sends: what was typed, or the computer's own name when the
    /// field is blank and there is one. Nil when there is no name to send.
    var savedName: String? {
        let name = normalized
        return name.isEmpty ? ownName : name
    }

    /// A name that fits, and a change to the name or the look.
    var canSave: Bool {
        guard !isTooLong, let name = savedName else { return false }
        return name != originalName || look != originalLook
    }
}

/// A computer's edit sheet: its name and, where the caller offers them, its
/// symbol and colour, whether it shows in the Inbox, and Forget behind a
/// confirm card. The caller saves optimistically and closes the sheet; this
/// view only collects the choice.
struct AidenMachineEditSheet: View {
    let symbol: String
    let hiddenFromInbox: Binding<Bool>?
    let onSave: (String, AidenMachineLook?) -> Void
    let onForget: (() -> Void)?
    let onCancel: () -> Void

    @Environment(\.aidenPalette) private var palette
    @State private var draft: AidenMachineEditDraft
    @State private var confirmingForget = false
    @ScaledMetric(relativeTo: .body) private var scaledTileSize: CGFloat = 44
    @ScaledMetric(relativeTo: .body) private var scaledHeaderSize: CGFloat = 64

    private var tileSize: CGFloat { min(scaledTileSize, 64) }
    private var headerSize: CGFloat { min(scaledHeaderSize, 80) }

    /// `ownName` lets a blank name fall back to the computer's own; `look`
    /// adds the symbol and colour grids. Without `hiddenFromInbox` or
    /// `onForget` those sections are left out, for a page that shows them itself.
    init(
        symbol: String = "desktopcomputer",
        name: String,
        ownName: String? = nil,
        look: AidenMachineLook? = nil,
        hiddenFromInbox: Binding<Bool>? = nil,
        onSave: @escaping (String, AidenMachineLook?) -> Void,
        onForget: (() -> Void)? = nil,
        onCancel: @escaping () -> Void
    ) {
        self.symbol = symbol
        self.hiddenFromInbox = hiddenFromInbox
        self.onSave = onSave
        self.onForget = onForget
        self.onCancel = onCancel
        _draft = State(initialValue: AidenMachineEditDraft(name: name, ownName: ownName, look: look))
    }

    init(
        symbol: String = "desktopcomputer",
        name: String,
        hiddenFromInbox: Binding<Bool>,
        onSave: @escaping (String) -> Void,
        onForget: @escaping () -> Void,
        onCancel: @escaping () -> Void
    ) {
        self.init(
            symbol: symbol, name: name, hiddenFromInbox: hiddenFromInbox,
            onSave: { name, _ in onSave(name) }, onForget: onForget, onCancel: onCancel
        )
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: AidenSpacing.xxl) {
                    header
                    AidenSettingsSection("Name", footer: nameFooter) {
                        TextField("Computer name", text: $draft.text, prompt: draft.ownName.map { Text($0) })
                            .accessibilityIdentifier("aiden.machine-name")
                            .aidenType(.rowValue)
                            .foregroundStyle(palette.foreground)
                            .textInputAutocapitalization(.words)
                            .autocorrectionDisabled()
                            .submitLabel(.done)
                            .onSubmit(save)
                            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                            .frame(minHeight: AidenSettingsTokens.rowMinHeight)
                    }
                    if let look = draft.look {
                        AidenSettingsSection("Symbol") {
                            AidenTileGrid(minimumWidth: tileSize + AidenSpacing.s, spacing: AidenSpacing.s) {
                                ForEach(AidenMachineSymbol.allCases, id: \.self) { symbol in
                                    symbolTile(symbol, look: look)
                                }
                            }
                            .padding(AidenSettingsTokens.rowHPadding)
                        }
                        AidenSettingsSection("Colour") {
                            AidenTileGrid(minimumWidth: tileSize + AidenSpacing.s, spacing: AidenSpacing.s) {
                                ForEach(AidenMachineColor.allCases, id: \.self) { color in
                                    colourTile(color, look: look)
                                }
                            }
                            .padding(AidenSettingsTokens.rowHPadding)
                        }
                    }
                    if let hiddenFromInbox {
                        AidenSettingsSection(footer: "A hidden computer stays paired. Its chats, approvals and questions leave Chats and the Inbox; open it any time from Computers.") {
                            AidenSettingsRow(icon: "tray", title: "Hide from Inbox", accessory: .toggle(hiddenFromInbox))
                        }
                    }
                    if onForget != nil {
                        Button { confirmingForget = true } label: { Text("Forget this computer") }
                            .buttonStyle(AidenCapsuleButtonStyle(kind: .softDanger, fullWidth: true))
                    }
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
                title: "Forget \(draft.originalName)?",
                message: "This phone stops reaching it. Pair it again to bring it back.",
                confirmTitle: "Forget",
                onCancel: { confirmingForget = false },
                onConfirm: {
                    confirmingForget = false
                    onForget?()
                }
            )
        }
    }

    @ViewBuilder
    private var header: some View {
        Group {
            if let look = draft.look {
                AidenMachineChipImage(symbol: look.symbol, color: look.color, size: headerSize)
            } else {
                Image(systemName: symbol)
                    .font(.system(size: 44, weight: .regular))
                    .foregroundStyle(palette.secondary)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.top, AidenSpacing.l)
        .accessibilityHidden(true)
    }

    private var nameFooter: LocalizedStringKey? {
        if draft.isTooLong { return "Use \(AidenMachineEditDraft.maxLength) characters or fewer." }
        if let ownName = draft.ownName {
            return "Leave it blank to use the computer's own name, \(ownName). The name only changes on this phone."
        }
        return nil
    }

    private func symbolTile(_ symbol: AidenMachineSymbol, look: AidenMachineLook) -> some View {
        let selected = look.symbol == symbol
        return Button {
            draft.look?.symbol = symbol
        } label: {
            AidenMachineSymbolTileFace(symbol: symbol, color: look.color, isSelected: selected, tileSize: tileSize)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(symbol.title)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func colourTile(_ color: AidenMachineColor, look: AidenMachineLook) -> some View {
        let selected = look.color == color
        return Button {
            draft.look?.color = color
        } label: {
            ZStack {
                Circle().fill(color.color)
                if selected {
                    Image(systemName: "checkmark")
                        .font(.body.weight(.bold))
                        .foregroundStyle(color.glyphColor)
                }
            }
            .frame(width: tileSize, height: tileSize)
            .frame(maxWidth: .infinity, minHeight: tileSize + AidenSpacing.s)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(color.title)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func save() {
        guard draft.canSave, let name = draft.savedName else { return }
        onSave(name, draft.look)
    }
}

#Preview("Edit computer") {
    @Previewable @State var hidden = false
    AidenMachineEditSheet(name: "Studio Mac", hiddenFromInbox: $hidden, onSave: { _ in }, onForget: {}, onCancel: {})
}

#Preview("Rename with look") {
    AidenMachineEditSheet(
        name: "Studio Mac", ownName: "Studio Mac",
        look: AidenMachineLook(symbol: .studio, color: .teal),
        onSave: { _, _ in }, onCancel: {}
    )
}
