import SwiftUI

/// Comparing the branch checked out with another: pick the other, then see
/// what differs and each file's diff.
struct AidenWorkspaceCompareSheet: View {
    let model: AidenWorkspaceGitModel
    let target: AidenWorkspaceGitTarget
    let workspace: AidenWorkspace

    private enum Step: Hashable { case result }

    @Environment(\.dismiss) private var dismiss
    @State private var path: [Step] = []
    @State private var base = ""
    @State private var isComparing = false
    @State private var openingFile: String?

    private var trimmed: String { base.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var canCompare: Bool { !trimmed.isEmpty && !isComparing && target.isConnected }
    private var others: [String] {
        model.branches.map { listed in listed.branches.filter { $0 != listed.current } } ?? []
    }

    var body: some View {
        NavigationStack(path: $path) {
            List {
                Section {
                    AidenLabeledField("Compare with", error: model.errorMessage) {
                        TextField("Base branch", text: $base)
                            .aidenGitNameField()
                            .submitLabel(.go)
                            .onSubmit(compare)
                    }
                    // Clear of the section's rounded corner, which would cut
                    // into the caption.
                    .padding(.top, AidenSpacing.s)
                    .listRowInsets(EdgeInsets())
                    .listRowBackground(Color.clear)
                    .listRowSeparator(.hidden)
                }
                if !others.isEmpty {
                    Section {
                        ForEach(others, id: \.self) { branch in
                            AidenRadioListRow(title: "\(branch)", isSelected: trimmed == branch) { base = branch }
                                .aidenCardListRow()
                        }
                    }
                }
            }
            .aidenCardList()
            .scrollDismissesKeyboard(.interactively)
            .aidenAnimation(.change, value: model.errorMessage)
            .aidenBottomActionBar {
                AidenBusyButton("Compare", isBusy: isComparing, action: compare)
                    .disabled(!canCompare)
                    .accessibilityIdentifier("git-compare")
            }
            .navigationTitle("Compare")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button { dismiss() } label: { Label("Close", systemImage: "xmark") }
                }
            }
            .navigationDestination(for: Step.self) { _ in result }
        }
        .presentationDragIndicator(.visible)
        .onAppear {
            if base.isEmpty { base = ["main", "master"].first(where: others.contains) ?? others.first ?? "" }
        }
        .onDisappear { model.errorMessage = nil }
    }

    @ViewBuilder private var result: some View {
        if let comparison = model.comparison {
            let files = comparison.files.map(AidenGitReviewFile.init)
            AidenLargeTitlePage("Compare", subtitle: "\(comparison.base) → \(comparison.head)") {
                if files.isEmpty {
                    AidenPlainNotice("No differences", message: String(localized: "These branches match.")) { EmptyView() }
                } else {
                    AidenSettingsSection("^[\(files.count) file](inflect: true) differ") {
                        ForEach(files) { file in
                            AidenGitFileRow(file: file, isOpening: openingFile == file.id) { open(file.id) }
                        }
                    } trailing: {
                        if let totals = AidenGitReviewScreen.totals(of: files) {
                            AidenLineCounts(additions: totals.additions, deletions: totals.deletions, style: .quiet)
                                .aidenType(.footnote)
                        }
                    }
                }
                if let failure = model.errorMessage { AidenRefusalText(failure) }
            }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
            .sheet(item: Binding(
                get: { model.selectedDiff },
                set: { if $0 == nil { model.dismissDiff() } }
            )) { AidenGitDiffSheet(diff: $0) }
        }
    }

    private func compare() {
        guard canCompare else { return }
        isComparing = true
        let base = trimmed
        Task {
            defer { isComparing = false }
            model.errorMessage = nil
            let found = await target.run { client, isCurrent in
                await model.compare(client: client, workspaceId: workspace.id, baseRef: base, isCurrent: isCurrent)
            }
            if found == true { path = [.result] }
        }
    }

    private func open(_ fileId: String) {
        guard let file = model.comparison?.files.first(where: { $0.id == fileId }) else { return }
        openingFile = fileId
        Task {
            await target.run { client, isCurrent in
                await model.diff(client: client, workspaceId: workspace.id, file: file, comparisonMode: true, isCurrent: isCurrent)
            }
            if openingFile == fileId { openingFile = nil }
        }
    }
}

/// One file's diff, over the page that listed it.
struct AidenGitDiffSheet: View {
    let diff: AidenGitDiff
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            AidenGitDiffText(diff: diff)
                .navigationTitle(Text(verbatim: (diff.displayPath as NSString).lastPathComponent))
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
                }
        }
        .presentationDragIndicator(.visible)
    }
}
