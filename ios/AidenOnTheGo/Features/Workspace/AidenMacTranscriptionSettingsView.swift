import SwiftUI

struct AidenMacTranscriptionSettingsView: View {
    @State private var model: AidenSpeechModelsModel
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    init(coordinator: AidenRemoteCoordinator) {
        _model = State(initialValue: AidenSpeechModelsModel(coordinator: coordinator))
    }

    var body: some View {
        AidenLargeTitlePage("Computer speech model") {
            if let status = model.status {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    AidenGroupedCard {
                        AidenSettingsRow(
                            title: "Engine",
                            accessory: .status(status.engine.ready ? "Ready" : "Unavailable", tone: status.engine.ready ? .neutral : .danger)
                        )
                    }
                    if let failure = status.engine.error { AidenRefusalText(failure) }
                }
                AidenSettingsSection("Models") {
                    ForEach(status.models) { speechModel in row(speechModel, status: status) }
                }
                if let failure = model.failure { AidenRefusalText(failure) }
            } else if let failure = model.failure {
                AidenLoadFailureLine("Couldn't load the computer's speech models.", reason: failure) { await model.load() }
            } else {
                AidenGroupedCard {
                    ForEach(0..<3, id: \.self) { index in
                        AidenSkeletonRow(showsIcon: false, titleWidth: [0.35, 0.5, 0.4][index])
                            .accessibilityHidden(index > 0)
                    }
                }
            }
        }
        .aidenAnimation(.change, value: model.status)
        .aidenAnimation(.change, value: model.failure)
        .task { await model.load() }
        .task(id: model.downloads.isEmpty) { await model.follow() }
        .refreshable { await model.load() }
    }

    private func row(_ speechModel: AidenSpeechModel, status: AidenSpeechStatus) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: AidenSpacing.m) {
                    words(speechModel).frame(maxWidth: .infinity, alignment: .leading)
                    action(speechModel, status: status)
                }
                VStack(alignment: .leading, spacing: 0) {
                    words(speechModel)
                    action(speechModel, status: status)
                }
            }
            if let download = speechModel.download, download.status == "downloading" {
                let words = download.phase == "extract" ? String(localized: "Installing…") : String(localized: "Downloading… \(download.percentage)%")
                ProgressView(value: Double(download.percentage), total: 100)
                    .tint(palette.foreground)
                    .accessibilityLabel(words)
                Text(verbatim: words)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .aidenValueTransition(Double(download.percentage))
                    .accessibilityHidden(true)
            }
            if let failure = speechModel.download?.error {
                Text(verbatim: failure)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.dangerText)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
        .padding(.vertical, AidenSettingsTokens.rowVPadding)
        .frame(minHeight: AidenSettingsTokens.rowMinHeight)
        .aidenSeparatorInset(hasIcon: false)
    }

    private func words(_ speechModel: AidenSpeechModel) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: speechModel.name)
                .aidenType(.rowTitle)
                .foregroundStyle(palette.foreground)
            Text(verbatim: "\(speechModel.sizeLabel) · \(speechModel.languagesLabel)")
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
            Text(verbatim: speechModel.description)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
        }
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private func action(_ speechModel: AidenSpeechModel, status: AidenSpeechStatus) -> some View {
        if speechModel.download?.status == "downloading" {
            button("Cancel", speechModel, .cancelDownload(speechModel.id))
        } else if speechModel.installed, status.selectedModelId == speechModel.id {
            Text("Selected")
                .aidenType(.control)
                .foregroundStyle(palette.secondary)
                .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        } else if speechModel.installed {
            button("Use", speechModel, .select(speechModel.id))
        } else {
            button("Download", speechModel, .download(speechModel.id))
        }
    }

    private func button(_ title: LocalizedStringKey, _ speechModel: AidenSpeechModel, _ change: AidenSpeechModelsMachine.Change) -> some View {
        Button {
            haptics?.play(.selection)
            Task { await model.apply(change) }
        } label: {
            Text(title)
                .aidenType(.control)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .frame(minWidth: AidenSettingsTokens.minimumHitSize, minHeight: AidenSettingsTokens.minimumHitSize)
                .contentShape(Rectangle())
                .opacity(model.change == nil ? 1 : 0.4)
        }
        .buttonStyle(AidenPressStyle())
        .disabled(model.change != nil)
        .accessibilityLabel(Text("\(Text(title)) \(speechModel.name)"))
    }
}
