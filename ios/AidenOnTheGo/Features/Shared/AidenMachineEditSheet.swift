import SwiftUI

/// A computer's kind and finish on this phone.
struct AidenMachineLook: Equatable, Sendable {
    var kind: AidenMachineKind
    var finish: AidenMachineFinish
}

/// What a computer's edit sheet holds: the name being typed and, where the
/// sheet offers them, the kind and finish. It says what Save would send and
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
/// kind and finish, whether it shows in the Inbox, and Forget behind a
/// confirm card. The caller saves optimistically and closes the sheet; this
/// view only collects the choice.
struct AidenMachineEditSheet: View {
    let hiddenFromInbox: Binding<Bool>?
    let onSave: (String, AidenMachineLook?) -> Void
    let onForget: (() -> Void)?
    let onCancel: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var draft: AidenMachineEditDraft
    @State private var confirmingForget = false
    @ScaledMetric(relativeTo: .body) private var scaledTileSize: CGFloat = 44
    @ScaledMetric(relativeTo: .body) private var scaledHeaderSize: CGFloat = 64

    private var tileSize: CGFloat { min(scaledTileSize, 64) }
    private var headerSize: CGFloat { min(scaledHeaderSize, 80) }

    /// `ownName` lets a blank name fall back to the computer's own; `look`
    /// adds the device and finish choices. Without `hiddenFromInbox` or
    /// `onForget` those sections are left out, for a page that shows them itself.
    init(
        name: String,
        ownName: String? = nil,
        look: AidenMachineLook? = nil,
        hiddenFromInbox: Binding<Bool>? = nil,
        onSave: @escaping (String, AidenMachineLook?) -> Void,
        onForget: (() -> Void)? = nil,
        onCancel: @escaping () -> Void
    ) {
        self.hiddenFromInbox = hiddenFromInbox
        self.onSave = onSave
        self.onForget = onForget
        self.onCancel = onCancel
        _draft = State(initialValue: AidenMachineEditDraft(name: name, ownName: ownName, look: look))
    }

    init(
        name: String,
        hiddenFromInbox: Binding<Bool>,
        onSave: @escaping (String) -> Void,
        onForget: @escaping () -> Void,
        onCancel: @escaping () -> Void
    ) {
        self.init(
            name: name, hiddenFromInbox: hiddenFromInbox,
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
                        AidenSettingsSection("Device") {
                            AidenTileGrid(minimumWidth: kindTileWidth, spacing: AidenSpacing.xs) {
                                ForEach(AidenMachineKind.allCases, id: \.self) { kind in
                                    kindTile(kind, look: look)
                                }
                            }
                            .padding(AidenSpacing.s)
                        }
                        AidenSettingsSection("Finish", footer: "Every device comes in every finish.") {
                            AidenTileGrid(minimumWidth: finishTileSize, spacing: AidenSpacing.xs) {
                                ForEach(AidenMachineFinish.allCases, id: \.self) { finish in
                                    finishTile(finish, look: look)
                                }
                            }
                            .padding(AidenSettingsTokens.rowHPadding)
                        }
                    }
                    if let hiddenFromInbox {
                        AidenSettingsSection(
                            footer:
                                "A hidden computer stays paired. Its chats, approvals and questions leave Chats and the Inbox; open it any time from Computers."
                        ) {
                            AidenSettingsRow(
                                icon: "tray", title: "Hide from Inbox", accessory: .toggle(hiddenFromInbox))
                        }
                    }
                    if onForget != nil {
                        Button {
                            confirmingForget = true
                        } label: {
                            Text("Forget this computer")
                        }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .softDanger, fullWidth: true))
                    }
                }
                .padding(.horizontal, AidenSpacing.l)
                .padding(.bottom, AidenSpacing.xxl)
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .frame(maxWidth: .infinity)
            }
            // The device and finish sit below the name, so a scroll puts the keyboard away.
            .scrollDismissesKeyboard(.interactively)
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
        .aidenConfirmOverlay(
            isPresented: confirmingForget,
            onDismiss: { confirmingForget = false },
            card: {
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
        )
    }

    /// The machine as it will look, and its kind and finish in words. Without
    /// a look to change, the plain iMac stands in.
    private var header: some View {
        let look = draft.look ?? AidenMachineLook(kind: .imac, finish: .silver)
        return VStack(spacing: AidenSpacing.s) {
            AidenMachineChipImage(
                kind: look.kind,
                finish: look.finish,
                size: headerSize
            )
            if draft.look != nil {
                Text(
                    "\(Text(look.kind.title).foregroundStyle(palette.foreground))\(Text(" · ").foregroundStyle(palette.secondary))\(Text(look.finish.title).foregroundStyle(look.finish.tintColor(on: palette)))"
                )
                .aidenType(.rowValue)
                .fontWeight(.semibold)
                .multilineTextAlignment(.center)
                .accessibilityElement()
                .accessibilityLabel("\(look.kind.title), \(look.finish.title)")
                .accessibilityIdentifier("aiden.machine-look")
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.top, AidenSpacing.l)
    }

    /// Wide enough for "Linux Workstation" on two lines.
    private var kindTileWidth: CGFloat { max(tileSize * 2, 92) }
    private var finishTileSize: CGFloat { max(tileSize, 44) }

    private func choose(_ change: () -> Void) {
        withAnimation(reduceMotion ? nil : .snappy(duration: 0.2)) { change() }
    }

    private var nameFooter: LocalizedStringKey? {
        if draft.isTooLong { return "Use \(AidenMachineEditDraft.maxLength) characters or fewer." }
        if let ownName = draft.ownName {
            return "Leave it blank to use the computer's own name, \(ownName). The name only changes on this phone."
        }
        return nil
    }

    private func kindTile(_ kind: AidenMachineKind, look: AidenMachineLook) -> some View {
        let selected = look.kind == kind
        return Button {
            choose { draft.look?.kind = kind }
        } label: {
            AidenMachineKindTileFace(kind: kind, finish: look.finish, isSelected: selected, tileSize: tileSize)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(kind.title)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("aiden.machine-kind.\(kind.rawValue)")
    }

    /// One finish: its bright accent with its soft body as the inner dot, the
    /// pair an iMac or MacBook wears. The chosen one shows a check.
    private func finishTile(_ finish: AidenMachineFinish, look: AidenMachineLook) -> some View {
        Button {
            choose { draft.look?.finish = finish }
        } label: {
            AidenSwatch(
                fill: Color(aidenRGB: finish.tones.accent),
                ring: Color(aidenRGB: finish.tones.body),
                isSelected: look.finish == finish,
                label: LocalizedStringKey(finish.title),
                size: min(tileSize, 44)
            )
            .frame(maxWidth: .infinity)
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("aiden.machine-finish.\(finish.rawValue)")
    }

    private func save() {
        guard draft.canSave, let name = draft.savedName else { return }
        onSave(name, draft.look)
    }
}

/// One kind of computer, drawn in the finish being picked, over its name.
/// The chosen tile sits on the pressed fill with its name in semibold;
/// with Differentiate Without Color it adds an outline.
struct AidenMachineKindTileFace: View {
    let kind: AidenMachineKind
    let finish: AidenMachineFinish
    let isSelected: Bool
    let tileSize: CGFloat

    @Environment(\.aidenPalette) private var palette
    @Environment(\.accessibilityDifferentiateWithoutColor) private var differentiateWithoutColor

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: AidenRadius.code, style: .continuous)
        VStack(spacing: AidenSpacing.xs) {
            AidenMachineArt(kind: kind, finish: finish, fill: 0.9)
                .frame(width: tileSize, height: tileSize)
            Text(kind.title)
                .aidenType(.statCaption)
                .fontWeight(isSelected ? .semibold : .regular)
                .foregroundStyle(isSelected ? palette.foreground : palette.secondary)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, AidenSpacing.s)
        .padding(.horizontal, AidenSpacing.xs)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(isSelected ? AidenSettingsTokens.pressedFill(palette) : Color.clear, in: shape)
        .overlay {
            if isSelected && differentiateWithoutColor {
                shape.strokeBorder(palette.foreground, lineWidth: 2)
            }
        }
        .contentShape(shape)
    }
}

#Preview("Edit computer") {
    @Previewable @State var hidden = false
    AidenMachineEditSheet(name: "Studio Mac", hiddenFromInbox: $hidden, onSave: { _ in }, onForget: {}, onCancel: {})
}

#Preview("Rename with look") {
    AidenMachineEditSheet(
        name: "Studio Mac", ownName: "Studio Mac",
        look: AidenMachineLook(kind: .imac, finish: .blush),
        onSave: { _, _ in }, onCancel: {}
    )
}
