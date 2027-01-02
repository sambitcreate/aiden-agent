import SwiftUI

private struct AidenBotMemoryEditTarget: Identifiable {
    let target: AidenBotMemoryTarget
    let entry: AidenBotMemoryEntry

    var id: String { "\(target.rawValue)|\(entry.id)" }
}

/// Profile → Memory: what the Bot knows about you and its own notes, each a
/// grouped card under its caption and how much room it uses. Swipe a row to
/// edit or delete it; Forget all at the foot asks first.
struct AidenBotMemoryView: View {
    @Bindable var model: AidenBotMemoryModel
    let canWrite: Bool
    /// The Bot's look, for the small sprite beside its name.
    var avatar: AidenBotSemanticAvatar?

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @ScaledMetric(relativeTo: .body) private var spriteSize: CGFloat = 28
    @State private var editing: AidenBotMemoryEditTarget?
    @State private var isConfirmingErase = false

    var body: some View {
        content
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            .navigationTitle(AidenBotMemoryCopy.title)
            .navigationBarTitleDisplayMode(.large)
            .task { if model.memory == nil { await model.load() } }
            .refreshable { await model.load() }
            .sheet(item: $editing) { target in
                AidenBotMemoryEditSheet(model: model, target: target.target, entry: target.entry)
            }
            .aidenConfirmCover(isPresented: isConfirmingErase, onDismiss: { isConfirmingErase = false }) {
                AidenConfirmCard(
                    title: "\(AidenBotMemoryCopy.forgetConfirmation(botName: model.botName))",
                    message: "\(AidenBotMemoryCopy.cantBeUndone)",
                    confirmTitle: "\(AidenBotMemoryCopy.forgetAll)",
                    onCancel: { isConfirmingErase = false },
                    onConfirm: {
                        isConfirmingErase = false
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
                Section {
                    header
                        .listRowBackground(Color.clear)
                        .listRowInsets(
                            EdgeInsets(
                                top: 0, leading: AidenSettingsTokens.rowHPadding, bottom: 0,
                                trailing: AidenSettingsTokens.rowHPadding))
                }
                if memory.readable {
                    group(.user, in: memory)
                    group(.memory, in: memory)
                } else {
                    unreadable
                }
                Section {
                    eraseButton
                }
            }
            .listStyle(.insetGrouped)
            .listSectionSpacing(AidenSpacing.xl)
            .scrollContentBackground(.hidden)
            .animation(reduceMotion ? nil : .snappy(duration: 0.25), value: memory)
        } else if let error = model.loadError {
            ContentUnavailableView {
                Label(error, systemImage: AidenBotMemorySymbol.name)
            } actions: {
                Button("Try Again") { Task { await model.load() } }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            }
        } else {
            AidenBotMemorySkeletonView()
        }
    }

    /// Whose memory this is: the Bot small, by name, under the title.
    private var header: some View {
        HStack(spacing: AidenSpacing.s) {
            if let avatar {
                AidenBotSemanticAvatarView(
                    avatar: avatar, name: model.botName, size: min(spriteSize, 44), isDecorative: true)
            }
            Text(verbatim: model.botName)
                .aidenType(.rowValue)
                .foregroundStyle(palette.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    private var unreadable: some View {
        Section {
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                Label(AidenBotMemoryCopy.unreadableTitle, systemImage: "exclamationmark.triangle")
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                Text(AidenBotMemoryCopy.unreadableDetail(botName: model.botName))
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
            .padding(.vertical, AidenSpacing.xs)
            .listRowBackground(palette.danger.opacity(0.1))
            .accessibilityElement(children: .combine)
        }
    }

    /// Plain danger text at the foot of the page, not another card.
    private var eraseButton: some View {
        Button(role: .destructive) {
            isConfirmingErase = true
        } label: {
            Text(AidenBotMemoryCopy.forgetAll)
                .aidenType(.rowTitle)
                .foregroundStyle(canWrite ? palette.danger : palette.secondary)
                .frame(maxWidth: .infinity, minHeight: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!canWrite)
        .listRowBackground(Color.clear)
        .listRowSeparator(.hidden)
    }

    private func group(_ target: AidenBotMemoryTarget, in memory: AidenBotMemory) -> some View {
        let group = memory.group(target)
        return Section {
            if group.entries.isEmpty {
                Text(
                    target == .user
                        ? AidenBotMemoryCopy.aboutYouEmpty(botName: model.botName)
                        : AidenBotMemoryCopy.notesEmpty(botName: model.botName)
                )
                .aidenType(.rowValue)
                .foregroundStyle(palette.secondary)
                .listRowBackground(AidenSettingsTokens.cardFill(palette))
            }
            ForEach(group.entries) { entry in
                row(entry, target: target)
            }
        } header: {
            caption(target, group: group)
        }
    }

    private func row(_ entry: AidenBotMemoryEntry, target: AidenBotMemoryTarget) -> some View {
        Text(entry.text)
            .aidenType(.rowValue)
            .foregroundStyle(palette.foreground)
            .textSelection(.enabled)
            .padding(.vertical, AidenSpacing.xs)
            .listRowBackground(AidenSettingsTokens.cardFill(palette))
            .listRowSeparatorTint(AidenSettingsTokens.separator(palette))
            // A full swipe would erase a memory with no way back; Delete takes a tap.
            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                if canWrite {
                    Button(AidenBotMemoryCopy.delete, systemImage: "trash", role: .destructive) {
                        Task { await model.delete(target: target, entryId: entry.id) }
                    }
                    Button(AidenBotMemoryCopy.edit, systemImage: "pencil") {
                        editing = AidenBotMemoryEditTarget(target: target, entry: entry)
                    }
                    .tint(palette.secondary)
                }
            }
            .contextMenu {
                if canWrite {
                    Button(AidenBotMemoryCopy.edit, systemImage: "pencil") {
                        editing = AidenBotMemoryEditTarget(target: target, entry: entry)
                    }
                    Button(AidenBotMemoryCopy.delete, systemImage: "trash", role: .destructive) {
                        Task { await model.delete(target: target, entryId: entry.id) }
                    }
                }
            }
    }

    /// "About you" with "47 of 1,375 characters" at its end.
    private func caption(_ target: AidenBotMemoryTarget, group: AidenBotMemoryGroup) -> some View {
        let usage = AidenBotMemoryCopy.usage(used: group.usedChars, limit: group.limitChars)
        return ViewThatFits(in: .horizontal) {
            HStack(alignment: .firstTextBaseline) {
                captionTitle(target)
                Spacer(minLength: AidenSpacing.s)
                captionUsage(usage)
            }
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                captionTitle(target)
                captionUsage(usage)
            }
        }
        .textCase(nil)
        .accessibilityElement(children: .combine)
    }

    private func captionTitle(_ target: AidenBotMemoryTarget) -> some View {
        Text(verbatim: AidenBotMemoryCopy.groupTitle(target, botName: model.botName))
            .aidenType(.sectionCaption)
            .foregroundStyle(palette.secondary)
            .accessibilityAddTraits(.isHeader)
    }

    private func captionUsage(_ usage: String) -> some View {
        Text(verbatim: usage)
            .aidenType(.footnote)
            .monospacedDigit()
            .foregroundStyle(palette.secondary)
    }
}

/// Skeleton rows while Memory loads (R15): its shape, never a spinner.
private struct AidenBotMemorySkeletonView: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            AidenBotSkeletonBlock(width: 160, height: 28, radius: 14, reduceMotion: reduceMotion)
            AidenBotSkeletonBlock(width: nil, height: 32, radius: 8, reduceMotion: reduceMotion)
            AidenBotSkeletonBlock(width: 120, height: 14, radius: 7, reduceMotion: reduceMotion)
                .padding(.top, AidenSpacing.m)
            AidenBotSkeletonBlock(width: nil, height: 104, radius: AidenRadius.card, reduceMotion: reduceMotion)
            AidenBotSkeletonBlock(width: 140, height: 14, radius: 7, reduceMotion: reduceMotion)
                .padding(.top, AidenSpacing.m)
            AidenBotSkeletonBlock(width: nil, height: 64, radius: AidenRadius.card, reduceMotion: reduceMotion)
        }
        .padding(.horizontal, AidenSpacing.xl)
        .padding(.top, AidenSpacing.xl)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading memory")
    }
}

/// Edit one memory: a text editor, a 500-character count and Save.
private struct AidenBotMemoryEditSheet: View {
    let model: AidenBotMemoryModel
    let target: AidenBotMemoryTarget
    let entry: AidenBotMemoryEntry

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @State private var text: String

    init(model: AidenBotMemoryModel, target: AidenBotMemoryTarget, entry: AidenBotMemoryEntry) {
        self.model = model
        self.target = target
        self.entry = entry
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
                    .scrollContentBackground(.hidden)
                    .padding(AidenSpacing.m)
                    .frame(minHeight: 160, alignment: .top)
                    .background(
                        AidenSettingsTokens.cardFill(palette),
                        in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous)
                    )
                    .accessibilityLabel(AidenBotMemoryCopy.groupTitle(target, botName: model.botName))
                Text("\(count) / \(AidenBotMemoryWire.maxEntryLength)")
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(count > AidenBotMemoryWire.maxEntryLength ? palette.danger : palette.secondary)
                    .frame(maxWidth: .infinity, alignment: .trailing)
                Spacer(minLength: 0)
            }
            .padding(AidenSpacing.l)
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            .navigationTitle(AidenBotMemoryCopy.edit)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    // The change shows at once; a failure comes back on the Memory page (R15).
                    Button(AidenBotMemoryCopy.save) {
                        model.saveInBackground(target: target, entryId: entry.id, text: text)
                        dismiss()
                    }
                    .disabled(!canSave)
                }
            }
        }
        .presentationDetents([.medium, .large])
    }
}
