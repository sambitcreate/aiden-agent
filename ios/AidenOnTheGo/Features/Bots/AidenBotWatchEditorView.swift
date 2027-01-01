import SwiftUI

/// One watch: what to look at, what counts and what to do about it. Back keeps
/// what was typed; only Discard draft or a confirmed save removes it.
struct AidenBotWatchEditorView: View {
    @Bindable var model: AidenBotWatchModel
    let botName: String

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var confirmingDelete = false
    @State private var confirmingRun = false
    @State private var confirmingDiscard = false
    /// What the page still shows while it leaves, after its draft is gone.
    @State private var last: (draft: AidenBotWatchDraft, baseline: AidenBotWatch?)?

    private var draft: AidenBotWatchDraft { model.draft ?? last?.draft ?? AidenBotWatchDraft() }
    private var watch: AidenBotWatch? { model.draft == nil ? last?.baseline : model.baseline }

    var body: some View {
        AidenLargeTitlePage(watch.map { "\($0.name)" } ?? "New watch") {
            trouble
            if let watch { power(watch) }
            AidenSettingsSection("Name") {
                AidenBotFieldRow("For example, Important mail", text: binding(\.name))
                    .accessibilityLabel("Name")
                    .accessibilityIdentifier("watch.name")
            }
            .disabled(!model.canEditDraft)
            AidenSettingsSection("What should \(botName) do?") {
                AidenBotFieldRow(
                    "For example, tell me when an important message arrives.", text: binding(\.prompt), lines: 3...12
                )
                .accessibilityLabel("What should \(botName) do?")
                .accessibilityIdentifier("watch.prompt")
            }
            .disabled(!model.canEditDraft)
            kinds
            sources
            conditions
            test
            if let watch { checks(watch) }
            if watch != nil {
                AidenDangerTextRow("Delete watch") { confirmingDelete = true }
                    .disabled(!canActOnSaved)
            }
            if model.hasChanges {
                AidenDangerTextRow("Discard draft") { confirmingDiscard = true }
                    .disabled(model.isBusy || model.uncertain)
                    .transition(.opacity)
            }
        }
        .aidenAnimation(.settle, value: draft.templateID)
        .aidenAnimation(.settle, value: model.sources?.choices.map(\.id))
        .aidenAnimation(.change, value: model.testResult)
        .aidenAnimation(.change, value: model.conflict?.revision)
        .aidenAnimation(.change, value: model.uncertain)
        .aidenAnimation(.change, value: model.confirmation)
        .aidenAnimation(.fade, value: model.hasChanges)
        .scrollDismissesKeyboard(.interactively)
        .navigationBarBackButtonHidden(model.isBusy)
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                if model.isBusy {
                    ProgressView().accessibilityLabel("Working")
                } else {
                    Button("Save") { Task { await model.saveDraft() } }
                        .aidenBotBarButton()
                        .disabled(!model.canSave || watch != nil && !model.hasChanges)
                        .accessibilityIdentifier("watch.save")
                }
            }
        }
        .onChange(of: model.draft, initial: true) { _, draft in
            if let draft { last = (draft, model.baseline) } else { dismiss() }
        }
        .aidenConfirmCover(isPresented: confirmingDelete, onDismiss: { confirmingDelete = false }) {
            AidenBotWatchDeleteCard(onCancel: { confirmingDelete = false }) {
                confirmingDelete = false
                if let watch { Task { await model.remove(watch) } }
            }
        }
        .aidenConfirmCover(isPresented: confirmingRun, onDismiss: { confirmingRun = false }) {
            AidenConfirmCard(
                title: "Run this watch now?",
                message: "Runs the saved watch under the Bot’s current access and limits. Unsaved draft changes are not used.",
                confirmTitle: "Run now",
                isDestructive: false,
                onCancel: { confirmingRun = false },
                onConfirm: {
                    confirmingRun = false
                    if let watch { Task { await model.run(watch) } }
                }
            )
        }
        .confirmationDialog("Discard this draft?", isPresented: $confirmingDiscard, titleVisibility: .visible) {
            Button("Discard draft", role: .destructive) { model.discardDraft() }
        }
        .alert("Watches", isPresented: Binding(get: { model.message != nil }, set: { if !$0 { model.message = nil } })) {
            Button("OK", role: .cancel) { model.message = nil }
        } message: {
            Text(model.message ?? "")
        }
    }

    // MARK: What stands in the way

    @ViewBuilder
    private var trouble: some View {
        if !model.canWrite {
            AidenBotPageNote("Connect to your paired computer with Bot write access to make changes. Your draft is kept.")
        }
        if model.uncertain {
            AidenBotPendingCard(
                title: "Waiting for confirmation",
                detail: "The computer may have accepted this request. Your draft stays frozen until its outcome is known.",
                checkTitle: "Check computer",
                retryTitle: "Retry same request",
                canRetry: model.canWrite && !model.isBusy,
                check: { Task { await model.load() } },
                retry: { Task { await model.retryPending() } }
            )
        }
        if let conflict = model.conflict { self.conflict(conflict) }
        if model.wasRemoved {
            AidenBotPageNote("This watch was removed on your computer. Your draft is kept for reference.", tone: .danger)
        }
    }

    private func conflict(_ latest: AidenBotWatch) -> some View {
        AidenSettingsSection(
            "Changed on your computer",
            footer: "Your draft is kept. Review the latest saved version before using its revision."
        ) {
            AidenSettingsRow(title: "\(latest.name)", subtitle: "\(latest.prompt)")
            AidenSettingsRow(
                title: "Every \(latest.everyMinutes) minutes", subtitle: "\(latest.source.label)",
                accessory: .value(latest.enabled ? "On" : "Paused")
            )
            switch latest.condition {
            case let .email(sender, subject, unread):
                if let sender { AidenSettingsRow(title: "Sender contains", accessory: .value("\(sender)")) }
                if let subject { AidenSettingsRow(title: "Subject contains", accessory: .value("\(subject)")) }
                AidenSettingsRow(title: unread ? "Unread messages only" : "Read and unread messages")
            case let .calendar(minutes, timezone):
                AidenSettingsRow(title: "Next \(minutes) minutes", accessory: .value("\(timezone)"))
            }
            AidenSettingsRow(title: "Keep draft and use latest revision", action: {
                haptics?.play(.soft)
                model.useLatestRevision()
            })
            .disabled(!model.canEditDraft)
        }
        .transition(.opacity)
    }

    // MARK: What to look at

    private var kinds: some View {
        AidenSettingsSection("What to watch") {
            ForEach(model.list?.templates ?? []) { template in
                AidenRadioListRow(
                    title: "\(template.title)",
                    subtitle: "\(template.available ? template.description : template.unavailableReason ?? template.description)",
                    isSelected: draft.templateID == template.id,
                    isEnabled: template.available
                ) {
                    if draft.templateID != template.id { model.selectTemplate(template.id) }
                }
            }
        }
        .disabled(!model.canEditDraft)
    }

    private var sources: some View {
        let isUsable = model.canEditDraft && model.selectedTemplate?.available == true
        return VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenSettingsSection("Where") {
                if let watch {
                    AidenRadioListRow(
                        title: "\(watch.source.resourceLabel)",
                        subtitle: "Saved · \(watch.source.providerLabel) · \(watch.source.accountLabel)",
                        isSelected: draft.sourceChoiceID == nil && watch.templateId == draft.templateID,
                        isEnabled: watch.templateId == draft.templateID
                    ) { model.draft?.sourceChoiceID = nil }
                }
                if model.sources != nil {
                    ForEach(model.eligibleSources) { source in
                        AidenRadioListRow(
                            title: "\(source.resourceLabel)",
                            subtitle: source.available
                                ? "\(source.providerLabel) · \(source.accountLabel)"
                                : "\(source.unavailableReason ?? "Unavailable")",
                            isSelected: draft.sourceChoiceID == source.id,
                            isEnabled: source.available
                        ) { model.draft?.sourceChoiceID = source.id }
                    }
                }
                AidenSettingsRow(title: model.sources == nil ? "Find sources" : "Look again", action: {
                    Task { await model.discover() }
                })
            }
            .disabled(!isUsable)
            if let found = model.sources {
                if model.eligibleSources.isEmpty {
                    AidenBotPageNote("No sources found. Connect or repair this provider on your paired computer.")
                }
                ForEach(Array(found.unavailableReasons.enumerated()), id: \.offset) { _, reason in AidenBotPageNote(reason) }
            } else if watch == nil {
                AidenBotPageNote("Your computer looks for the accounts it can check. Choose one before saving.")
            }
        }
    }

    // MARK: What counts

    private var conditions: some View {
        AidenSettingsSection(draft.templateID == .mailMessages ? "Only messages that" : "How far ahead") {
            if draft.templateID == .mailMessages {
                AidenBotFieldRow("Sender contains (optional)", text: binding(\.sender))
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                AidenBotFieldRow("Subject contains (optional)", text: binding(\.subject))
                AidenSettingsRow(title: "Are unread", accessory: .toggle(binding(\.unreadOnly)))
            } else {
                Stepper(value: choosing(\.lookAheadMinutes), in: 15...1440, step: 15) {
                    Text("Next \(draft.lookAheadMinutes) minutes")
                        .aidenType(.rowTitle)
                        .foregroundStyle(palette.foreground)
                        .aidenValueTransition(Double(draft.lookAheadMinutes))
                }
                .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                .padding(.vertical, AidenSettingsTokens.rowVPadding)
                .frame(minHeight: AidenSettingsTokens.rowMinHeight)
                .aidenSeparatorInset(hasIcon: false)
                .aidenAnimation(.change, value: draft.lookAheadMinutes)
                NavigationLink {
                    AidenTimeZoneListView(selection: binding(\.timezone))
                } label: {
                    AidenSettingsRow(title: "Time zone", accessory: .valueChevron("\(draft.timezone)"))
                }
                .buttonStyle(AidenSettingsRowButtonStyle())
            }
            AidenSettingsMenuRow(
                title: "Check every",
                selection: choosing(\.everyMinutes),
                options: model.selectedTemplate?.intervals ?? AidenBotWatchWire.intervals,
                label: { "\($0) minutes" }
            )
        }
        .disabled(!model.canEditDraft || model.selectedTemplate?.available != true)
    }

    private var test: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xxl) {
            AidenSettingsSection(
                footer: "A test reads a bounded preview. It doesn’t run the Bot or change the saved baseline. To test edited conditions, find and choose a source first."
            ) {
                AidenSettingsRow(title: "Test check", action: { Task { await model.testDraft() } })
                    .disabled(!model.canTestDraft)
            }
            if let result = model.testResult {
                AidenBotWatchTestSection(result: result)
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
        }
    }

    // MARK: The saved watch

    private var canActOnSaved: Bool { model.canEditDraft && model.conflict == nil && !model.wasRemoved }

    private func power(_ watch: AidenBotWatch) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenGroupedCard {
                AidenSettingsRow(
                    title: "On",
                    subtitle: "\(watch.state.label)",
                    accessory: .toggle(Binding(
                        get: { watch.enabled },
                        set: { enabled in Task { await model.setEnabled(watch, enabled) } }
                    ))
                )
            }
            .disabled(!canActOnSaved)
            if let problem = watch.lastError { AidenBotPageNote(problem, tone: .danger) }
        }
    }

    private func checks(_ watch: AidenBotWatch) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenGroupedCard {
                if let stamp = watch.lastCheckAt { AidenSettingsRow(title: "Last checked", accessory: .value("\(date(stamp))")) }
                if let stamp = watch.nextCheckAt { AidenSettingsRow(title: "Next check", accessory: .value("\(date(stamp))")) }
                if let stamp = watch.lastRunAt { AidenSettingsRow(title: "Last run", accessory: .value("\(date(stamp))")) }
                AidenSettingsRow(title: "Run now", action: { confirmingRun = true })
            }
            .disabled(!canActOnSaved)
            if let said = model.confirmation, said.showsWords {
                AidenBotPageNote(said.words)
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
        }
    }

    private func binding<T>(_ keyPath: WritableKeyPath<AidenBotWatchDraft, T>) -> Binding<T> {
        Binding(get: { draft[keyPath: keyPath] }, set: { model.draft?[keyPath: keyPath] = $0 })
    }

    /// A choice made by tapping, which is felt.
    private func choosing<T: Equatable>(_ keyPath: WritableKeyPath<AidenBotWatchDraft, T>) -> Binding<T> {
        Binding {
            draft[keyPath: keyPath]
        } set: { value in
            guard draft[keyPath: keyPath] != value else { return }
            haptics?.play(.selection)
            model.draft?[keyPath: keyPath] = value
        }
    }

    private func date(_ milliseconds: Int) -> String {
        Date(timeIntervalSince1970: Double(milliseconds) / 1000).formatted(date: .abbreviated, time: .shortened)
    }
}

/// Every time zone, by name.
struct AidenTimeZoneListView: View {
    @Binding var selection: String

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var query = ""

    private var names: [String] {
        let all = TimeZone.knownTimeZoneIdentifiers
        guard !query.isEmpty else { return all }
        return all.filter { spaced($0).localizedCaseInsensitiveContains(query) }
    }

    var body: some View {
        List(names, id: \.self) { name in
            Button {
                if name != selection { haptics?.play(.selection) }
                selection = name
                dismiss()
            } label: {
                HStack {
                    Text(spaced(name))
                        .aidenType(.rowTitle)
                        .foregroundStyle(palette.foreground)
                    Spacer(minLength: AidenSpacing.s)
                    if name == selection {
                        Image(systemName: "checkmark").foregroundStyle(palette.accent).accessibilityLabel("Selected")
                    }
                }
                .contentShape(Rectangle())
            }
            .listRowBackground(AidenSettingsTokens.cardFill(palette))
            .listRowSeparatorTint(AidenSettingsTokens.separator(palette))
        }
        .scrollContentBackground(.hidden)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .searchable(text: $query, prompt: "Find a city")
        .navigationTitle("Time zone")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func spaced(_ name: String) -> String { name.replacingOccurrences(of: "_", with: " ") }
}
