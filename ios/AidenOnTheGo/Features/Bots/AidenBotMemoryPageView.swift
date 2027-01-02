import SwiftUI

private struct AidenBotMemoryEditTarget: Identifiable {
    let target: AidenBotMemoryTarget
    let entry: AidenBotMemoryEntry

    var id: String { "\(target.rawValue)|\(entry.id)" }
}

/// Profile → Memory: what the Bot knows about you and its own notes, as plain
/// lines on the page. Tap one to change or delete it; Forget everything at the
/// foot asks first.
struct AidenBotMemoryView: View {
    @Bindable var model: AidenBotMemoryModel
    let canWrite: Bool

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var editing: AidenBotMemoryEditTarget?
    @State private var isConfirmingErase = false

    var body: some View {
        content
            .aidenBotPageGround()
            .navigationTitle(AidenBotMemoryCopy.title)
            .navigationBarTitleDisplayMode(.inline)
            .task { if model.memory == nil { await model.load() } }
            .refreshable { await model.load() }
            .aidenHaptic(.error, trigger: model.errorMessage)
            .sheet(item: $editing) { target in
                AidenBotMemoryEditSheet(model: model, target: target.target, entry: target.entry) {
                    delete(target.entry, from: target.target)
                }
            }
            .aidenConfirmCover(isPresented: isConfirmingErase, onDismiss: { isConfirmingErase = false }) {
                AidenConfirmCard(
                    title: "\(AidenBotMemoryCopy.forgetConfirmation(botName: model.botName))",
                    message: "\(AidenBotMemoryCopy.cantBeUndone)",
                    confirmTitle: "\(AidenBotMemoryCopy.forgetAll)",
                    onCancel: { isConfirmingErase = false },
                    onConfirm: {
                        isConfirmingErase = false
                        haptics?.play(.firm)
                        Task { await model.erase() }
                    }
                )
            }
            .alert(
                "Something Went Wrong",
                isPresented: Binding(
                    get: { model.errorMessage != nil },
                    set: { if !$0 { model.errorMessage = nil } }
                )
            ) {
                Button("OK", role: .cancel) { model.errorMessage = nil }
            } message: {
                Text(model.errorMessage ?? AidenBotMemoryCopy.notSaved)
            }
    }

    @ViewBuilder
    private var content: some View {
        if let memory = model.memory {
            List {
                if memory.readable {
                    group(.user, in: memory)
                    group(.memory, in: memory)
                } else {
                    unreadable
                }
                foot(memory)
            }
            .aidenBotPlainList()
            .aidenAnimation(.settle, value: memory)
        } else if let error = model.loadError {
            AidenPlainNotice("\(error)") {
                Button("Try Again") { Task { await model.load() } }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            }
            .frame(maxHeight: .infinity)
        } else {
            AidenBotMemorySkeletonView()
        }
    }

    private func delete(_ entry: AidenBotMemoryEntry, from target: AidenBotMemoryTarget) {
        haptics?.play(.firm)
        Task { await model.delete(target: target, entryId: entry.id) }
    }

    private var unreadable: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            Text(AidenBotMemoryCopy.unreadableTitle)
                .aidenType(.rowTitle)
                .foregroundStyle(palette.foreground)
            Text(AidenBotMemoryCopy.unreadableDetail(botName: model.botName))
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
        }
        .padding(.vertical, AidenSpacing.l)
        .accessibilityElement(children: .combine)
        .modifier(AidenBotPlainLine(separated: false))
    }

    private func foot(_ memory: AidenBotMemory) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { isConfirmingErase = true } label: {
                Text(AidenBotMemoryCopy.forgetAll)
                    .aidenType(.rowTitle)
                    .foregroundStyle(canWrite ? palette.dangerText : palette.secondary)
                    .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(AidenPressStyle(scale: 1))
            .disabled(!canWrite)
            if canWrite, memory.readable, memory.entryCount > 0 {
                Text(AidenBotMemoryCopy.howToChange)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
        }
        .padding(.top, AidenSpacing.xxl)
        .padding(.bottom, AidenSpacing.l)
        .modifier(AidenBotPlainLine(separated: false))
    }

    @ViewBuilder
    private func group(_ target: AidenBotMemoryTarget, in memory: AidenBotMemory) -> some View {
        let group = memory.group(target)
        caption(target, group: group)
            .modifier(AidenBotPlainLine(separated: false))
        if group.entries.isEmpty {
            Text(target == .user
                 ? AidenBotMemoryCopy.aboutYouEmpty(botName: model.botName)
                 : AidenBotMemoryCopy.notesEmpty(botName: model.botName))
                .aidenType(.rowTitle)
                .foregroundStyle(palette.secondary)
                .padding(.vertical, AidenSpacing.l)
                .modifier(AidenBotPlainLine(separated: false))
        }
        ForEach(group.entries) { entry in
            row(entry, target: target)
                .modifier(AidenBotPlainLine(separated: entry.id != group.entries.last?.id))
        }
    }

    @ViewBuilder
    private func row(_ entry: AidenBotMemoryEntry, target: AidenBotMemoryTarget) -> some View {
        let line = Text(entry.text)
            .aidenType(.rowTitle)
            .foregroundStyle(palette.foreground)
            .multilineTextAlignment(.leading)
            .padding(.vertical, AidenSpacing.l)
            .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
            .contentShape(Rectangle())
        if canWrite {
            Button { edit(entry, target) } label: { line }
                .buttonStyle(AidenPressStyle(scale: 1))
                .accessibilityHint("Change or delete it")
                // A full swipe would erase a memory with no way back; Delete takes a tap.
                .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                    Button(AidenBotMemoryCopy.delete, systemImage: "trash", role: .destructive) { delete(entry, from: target) }
                        .tint(palette.fillDanger)
                    Button(AidenBotMemoryCopy.edit, systemImage: "pencil") { edit(entry, target) }
                        .tint(palette.secondary)
                }
                .contextMenu {
                    copyButton(entry)
                    Button(AidenBotMemoryCopy.edit, systemImage: "pencil") { edit(entry, target) }
                    Button(AidenBotMemoryCopy.delete, systemImage: "trash", role: .destructive) { delete(entry, from: target) }
                }
        } else {
            line.contextMenu { copyButton(entry) }
        }
    }

    private func edit(_ entry: AidenBotMemoryEntry, _ target: AidenBotMemoryTarget) {
        editing = AidenBotMemoryEditTarget(target: target, entry: entry)
    }

    private func copyButton(_ entry: AidenBotMemoryEntry) -> some View {
        Button("Copy", systemImage: "doc.on.doc") {
            UIPasteboard.general.string = entry.text
            haptics?.play(.success)
        }
    }

    /// "About you", with how full it is once it nears its limit. VoiceOver
    /// always has the amount.
    private func caption(_ target: AidenBotMemoryTarget, group: AidenBotMemoryGroup) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            Text(verbatim: AidenBotMemoryCopy.groupTitle(target, botName: model.botName))
                .aidenType(.sectionCaption)
            if let usage = AidenBotMemoryCopy.visibleUsage(group) {
                Text(verbatim: usage)
                    .aidenType(.footnote)
                    .monospacedDigit()
            }
        }
        .foregroundStyle(palette.secondary)
        .padding(.top, target == .user ? AidenSpacing.s : AidenSpacing.xxl)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(AidenBotMemoryCopy.groupTitle(target, botName: model.botName))
        .accessibilityValue(AidenBotMemoryCopy.usage(used: group.usedChars, limit: group.limitChars))
        .accessibilityAddTraits(.isHeader)
    }
}

/// A line of the page: no card, and a hairline only between two of a kind.
struct AidenBotPlainLine: ViewModifier {
    let separated: Bool

    @Environment(\.aidenPalette) private var palette

    func body(content: Content) -> some View {
        content
            .listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.xl, bottom: 0, trailing: AidenSpacing.xl))
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden, edges: .top)
            .listRowSeparator(separated ? .visible : .hidden, edges: .bottom)
            .listRowSeparatorTint(AidenSettingsTokens.separator(palette))
    }
}

extension View {
    /// A page of plain lines: no cards, no row height but the text's own.
    func aidenBotPlainList() -> some View {
        listStyle(.plain)
            .environment(\.defaultMinListRowHeight, 0)
            .scrollContentBackground(.hidden)
            .frame(maxWidth: AidenSettingsTokens.readableWidth)
            .frame(maxWidth: .infinity)
            .aidenBotPageGround()
    }

    fileprivate func aidenBotPageGround() -> some View { modifier(AidenBotPageGround()) }
}

private struct AidenBotPageGround: ViewModifier {
    @Environment(\.aidenPalette) private var palette

    func body(content: Content) -> some View {
        content.background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
    }
}

/// Memory's shape while it loads (R15): captions over plain lines.
private struct AidenBotMemorySkeletonView: View {
    @Environment(\.aidenReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xl) {
            block(80, 14)
            block(260, 16)
            block(200, 16)
            block(100, 14).padding(.top, AidenSpacing.l)
            block(280, 16)
            block(220, 16)
        }
        .padding(.horizontal, AidenSpacing.xl)
        .padding(.top, AidenSpacing.s)
        .frame(maxWidth: AidenSettingsTokens.readableWidth, alignment: .leading)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading memory")
    }

    private func block(_ width: CGFloat, _ height: CGFloat) -> some View {
        AidenBotSkeletonBlock(width: width, height: height, radius: height / 2, reduceMotion: reduceMotion)
    }
}

/// Edit one memory: a text editor, a 500-character count, Save, and Delete.
private struct AidenBotMemoryEditSheet: View {
    let model: AidenBotMemoryModel
    let target: AidenBotMemoryTarget
    let entry: AidenBotMemoryEntry
    let onDelete: () -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @State private var text: String

    init(model: AidenBotMemoryModel, target: AidenBotMemoryTarget, entry: AidenBotMemoryEntry, onDelete: @escaping () -> Void) {
        self.model = model
        self.target = target
        self.entry = entry
        self.onDelete = onDelete
        _text = State(initialValue: entry.text)
    }

    private var trimmed: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var count: Int { trimmed.unicodeScalars.count }
    private var canSave: Bool {
        !trimmed.isEmpty && count <= AidenBotMemoryWire.maxEntryLength && trimmed != entry.text
    }

    var body: some View {
        NavigationStack {
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                TextEditor(text: $text)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .scrollContentBackground(.hidden)
                    .padding(AidenSpacing.m)
                    .frame(minHeight: 160, alignment: .top)
                    .background(AidenSettingsTokens.cardFill(palette), in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
                    .accessibilityLabel(AidenBotMemoryCopy.groupTitle(target, botName: model.botName))
                Text("\(count) / \(AidenBotMemoryWire.maxEntryLength)")
                    .aidenType(.footnote)
                    .monospacedDigit()
                    .foregroundStyle(count > AidenBotMemoryWire.maxEntryLength ? palette.dangerText : palette.secondary)
                    .frame(maxWidth: .infinity, alignment: .trailing)
                AidenDangerTextRow("Delete this") {
                    dismiss()
                    onDelete()
                }
                Spacer(minLength: 0)
            }
            .padding(AidenSpacing.l)
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            .navigationTitle(AidenBotMemoryCopy.edit)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .aidenBotBarButton()
                }
                ToolbarItem(placement: .confirmationAction) {
                    // The change shows at once; a failure comes back on the Memory page (R15).
                    Button(AidenBotMemoryCopy.save) {
                        model.saveInBackground(target: target, entryId: entry.id, text: text)
                        dismiss()
                    }
                    .aidenBotBarButton()
                    .disabled(!canSave)
                }
            }
        }
        .presentationDetents([.medium, .large])
    }
}
