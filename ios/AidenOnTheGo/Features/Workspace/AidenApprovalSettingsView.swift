import SwiftUI

/// Contract revision 61 (`approvals:settings`): Settings → Approvals. When
/// Aiden asks, then the rules that decide for one tool or app.
struct AidenApprovalSettingsView: View {
    @State var model: AidenApprovalSettingsModel
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var isAddingRule = false

    var body: some View {
        AidenLargeTitlePage("Approvals") {
            if model.mode == nil, model.rules == nil, !model.isLoading, let failure = model.loadFailure {
                AidenLoadFailureLine("Couldn't load your approvals.", reason: failure) { await model.load() }
            } else {
                modes
                rules
                if !model.rows(in: .mac).isEmpty { allowedOnComputer }
                if let failure = model.loadFailure {
                    AidenRefusalText(failure)
                }
            }
        }
        .aidenAnimation(.change, value: model.mode == nil)
        .aidenAnimation(.change, value: model.rules)
        .aidenAnimation(.change, value: model.errorMessage)
        .task { await model.load() }
        .refreshable { await model.load() }
        .sheet(isPresented: $isAddingRule) {
            AidenApprovalRulePickerView(model: model)
        }
    }

    private var modes: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenSettingsSection("When Aiden asks", footer: "Passwords and codes always come to you.") {
                if let mode = model.mode {
                    ForEach(AidenApprovalMode.allCases) { option in
                        let isOffered = option != .auto || mode.autoAvailable
                        AidenRadioListRow(
                            title: "\(AidenApprovalSettingsCopy.title(option))",
                            subtitle: "\(isOffered ? AidenApprovalSettingsCopy.help(option) : AidenApprovalSettingsCopy.autoUnavailable)",
                            isSelected: mode.mode == option,
                            isEnabled: isOffered
                        ) {
                            Task { await settle { await model.setMode(option) } failed: { model.modeFailure } }
                        }
                        .accessibilityIdentifier("aiden.approval-mode.\(option.rawValue)")
                    }
                } else {
                    skeletonRows
                }
            }
            // One choice at a time reaches the computer. The rows keep their
            // ink while it does, because it's nearly always instant.
            .allowsHitTesting(!model.isSavingMode)
            if let failure = model.modeFailure {
                AidenRefusalText(failure)
            }
        }
    }

    @ViewBuilder private var rules: some View {
        if let listed = model.rules, listed.unreadable {
            VStack(alignment: .leading, spacing: 0) {
                AidenSectionCaption("Rules") { EmptyView() }
                AidenLoadFailureLine("Couldn't read your rules.", reason: AidenApprovalSettingsCopy.unreadable) { await model.load() }
            }
        } else {
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                AidenSettingsSection(
                    "Rules",
                    footer: "Rules decide for one tool or app, so you aren't asked again. What you block is stopped in every mode."
                ) {
                    if model.rules == nil, model.isLoading {
                        skeletonRows
                    } else {
                        ForEach(model.decided) { row in ruleRow(row) }
                        AidenSettingsRow(title: "Add a rule", accessory: .chevron) {
                            model.beginAdding()
                            isAddingRule = true
                        }
                        .disabled(model.rules == nil)
                    }
                }
                if let failure = model.ruleFailure {
                    AidenRefusalText(failure)
                }
            }
        }
    }

    private var allowedOnComputer: some View {
        AidenSettingsSection(
            "Allowed on your computer",
            footer: "Commands, file changes and Computer Use you allowed for a workspace, a Bot or a chat. Remove one to be asked again in Ask and Auto; Never ask goes ahead without them."
        ) {
            ForEach(model.rows(in: .mac)) { row in ruleRow(row) }
        }
    }

    private var skeletonRows: some View {
        ForEach(0..<3, id: \.self) { index in
            AidenSkeletonRow(showsIcon: false, titleWidth: [0.3, 0.5, 0.4][index])
                .accessibilityHidden(index > 0)
        }
    }

    private func ruleRow(_ row: AidenApprovalRuleRow) -> some View {
        Menu {
            if !row.decisions.isEmpty {
                Picker("What happens", selection: decision(of: row)) {
                    ForEach(row.decisions, id: \.self) { decision in
                        Text(AidenApprovalSettingsCopy.decisionTitle(decision)).tag(Optional(decision))
                    }
                }
            }
            Button("Remove", systemImage: "trash", role: .destructive) {
                Task { await settle { await model.remove(row) } failed: { model.ruleFailure } }
            }
        } label: {
            AidenSettingsRow(
                title: "\(row.title)",
                subtitle: "\(AidenApprovalSettingsCopy.line(row))",
                accessory: .menu
            )
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .disabled(model.busyRefs.contains(row.ref))
        .accessibilityLabel(row.title)
        .accessibilityValue(AidenApprovalSettingsCopy.line(row))
        .accessibilityHint("Changes or removes this rule.")
        .aidenSeparatorInset(hasIcon: false)
    }

    private func decision(of row: AidenApprovalRuleRow) -> Binding<AidenApprovalRuleDecision?> {
        Binding(
            get: { row.decisions.first { AidenApprovalSettingsModel.group(for: $0) == row.group } },
            set: { next in
                guard let next, AidenApprovalSettingsModel.group(for: next) != row.group else { return }
                haptics?.play(.selection)
                Task { await settle { await model.change(row, to: next) } failed: { model.ruleFailure } }
            }
        )
    }

    /// The tap was felt already, so only a refusal is felt again.
    private func settle(_ change: () async -> Bool, failed: () -> String?) async {
        if await !change(), failed() != nil { haptics?.play(.error) }
    }
}

/// Add a rule: pick a tool or a connected app from the computer's list, then
/// what happens when Aiden reaches for it.
struct AidenApprovalRulePickerView: View {
    let model: AidenApprovalSettingsModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var query = ""
    @State private var chosen: AidenApprovalRulePickerOption?
    @State private var decision: AidenApprovalRuleDecision = .ask

    private var options: [AidenApprovalRulePickerOption] {
        let all = model.picker?.options ?? []
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return all }
        return all.filter { $0.label.localizedCaseInsensitiveContains(trimmed) }
    }

    private var groups: [String] {
        options.reduce(into: [String]()) { result, option in
            if !result.contains(option.group) { result.append(option.group) }
        }
    }

    var body: some View {
        NavigationStack {
            Group {
                if pinsOutcome {
                    list.aidenBottomActionBar { if let chosen { outcome(of: chosen) } }
                } else {
                    ScrollViewReader { scroller in
                        list.onChange(of: chosen) {
                            withAidenMotion(.change, reduceMotion: reduceMotion) { scroller.scrollTo(Self.outcomeID) }
                        }
                    }
                }
            }
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search tools and apps")
            .autocorrectionDisabled()
            .navigationTitle("Add a rule")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Add", action: add)
                        .disabled(chosen == nil || model.isAdding)
                }
            }
            .task { if model.picker == nil { await model.loadPicker() } }
        }
        .presentationDragIndicator(.visible)
    }

    private static let outcomeID = "outcome"

    private var list: some View {
        List {
            if model.picker == nil { waiting }
            ForEach(groups, id: \.self) { group in
                Section {
                    ForEach(options.filter { $0.group == group }) { option in
                        AidenRadioListRow(
                            title: "\(option.label)",
                            subtitle: option.description.map { "\($0)" },
                            isSelected: chosen == option
                        ) {
                            withAidenMotion(.change, reduceMotion: reduceMotion) { chosen = option }
                        }
                        .aidenCardListRow()
                    }
                } header: {
                    Text(verbatim: group)
                        .aidenType(.sectionCaption)
                        .foregroundStyle(palette.secondary)
                        .textCase(nil)
                }
                if !pinsOutcome, let chosen, chosen.group == group, options.contains(chosen) {
                    outcome(of: chosen).aidenBareListRow().id(Self.outcomeID)
                }
            }
            if model.picker != nil, options.isEmpty {
                AidenPlainNotice("No matches", message: query.isEmpty ? nil : String(localized: "Try another name."))
                    .aidenBareListRow()
            }
        }
        .aidenCardList()
    }

    @ViewBuilder private var waiting: some View {
        if let failure = model.pickerFailure, !model.isLoadingPicker {
            AidenLoadFailureLine("Couldn't load the list.", reason: failure) { await model.loadPicker() }
                .aidenBareListRow()
        } else {
            Section {
                ForEach(0..<4, id: \.self) { index in
                    AidenSkeletonRow(showsIcon: false, titleWidth: [0.35, 0.5, 0.3, 0.45][index], showsSubtitle: false)
                        .accessibilityHidden(index > 0)
                        .aidenCardListRow()
                }
            }
        }
    }

    /// Pinned, it stays in reach however long the list is. The largest text
    /// would leave no room for the list, so there it goes under the choice.
    private var pinsOutcome: Bool { !dynamicTypeSize.isAccessibilitySize }

    /// What happens, in words, before Add makes it so.
    private func outcome(of option: AidenApprovalRulePickerOption) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenPillSegmentedControl(
                selection: $decision,
                options: AidenApprovalRuleDecision.allCases,
                accessibilityLabel: "What happens"
            ) { "\(AidenApprovalSettingsCopy.decisionTitle($0))" }
            Text(AidenApprovalSettingsCopy.outcome(decision, for: option))
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                .aidenValueTransition()
            if let failure = model.addFailure {
                AidenRefusalText(failure)
            }
        }
        .aidenAnimation(.change, value: decision)
        .aidenAnimation(.change, value: model.addFailure)
        .transition(.aidenArrive(reduceMotion: reduceMotion))
    }

    private func add() {
        guard let chosen else { return }
        Task {
            if await model.add(chosen, decision: decision) {
                haptics?.play(.success)
                dismiss()
            } else if model.addFailure != nil {
                haptics?.play(.error)
            }
        }
    }
}
