import SwiftUI

struct AidenMacTranscriptionSettingsView: View {
    @State private var model: AidenSpeechModelsModel

    init(coordinator: AidenRemoteCoordinator) {
        _model = State(initialValue: AidenSpeechModelsModel(coordinator: coordinator))
    }

    var body: some View {
        List {
            if let status = model.status {
                Section {
                    LabeledContent("Engine", value: status.engine.ready ? "Ready" : "Unavailable")
                    if let engineError = status.engine.error {
                        Text(engineError).font(.caption).foregroundStyle(.red)
                    }
                }
                Section("Models") {
                    ForEach(status.models) { model in
                        VStack(alignment: .leading, spacing: 8) {
                            HStack(alignment: .firstTextBaseline) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(model.name).font(.body.weight(.semibold))
                                    Text("\(model.sizeLabel) · \(model.languagesLabel)")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                Spacer()
                                modelAction(model, status: status)
                            }
                            if let download = model.download, download.status == "downloading" {
                                ProgressView(value: Double(download.percentage), total: 100)
                                Text(download.phase == "extract" ? "Installing…" : "Downloading… \(download.percentage)%")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            Text(model.description).font(.caption).foregroundStyle(.secondary)
                            if let failure = model.download?.error {
                                Text(failure).font(.caption).foregroundStyle(.red)
                            }
                        }
                        .padding(.vertical, 4)
                    }
                }
            } else if model.isLoading {
                ProgressView("Loading computer speech models…")
            }
            if let failure = model.failure {
                Section { Text(failure).foregroundStyle(.red) }
            }
        }
        .navigationTitle("Computer Transcription")
        .navigationBarTitleDisplayMode(.inline)
        .task { await model.load() }
        .task(id: model.downloads.isEmpty) { await model.follow() }
        .refreshable { await model.load() }
    }

    @ViewBuilder
    private func modelAction(_ speechModel: AidenSpeechModel, status: AidenSpeechStatus) -> some View {
        if speechModel.download?.status == "downloading" {
            Button("Cancel") { Task { await model.apply(.cancelDownload(speechModel.id)) } }
        } else if speechModel.installed && status.selectedModelId == speechModel.id {
            Text("Selected").font(.caption.weight(.semibold)).foregroundStyle(.tint)
        } else if speechModel.installed {
            Button("Use") { Task { await model.apply(.select(speechModel.id)) } }
        } else {
            Button("Download") { Task { await model.apply(.download(speechModel.id)) } }
        }
    }
}
