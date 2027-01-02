import SwiftUI

/// The page a workspace's Artifacts tile opens: the pages Aiden saved in the
/// workspace, newest first. A row opens its page as a read-only snapshot in
/// the sandboxed viewer, drawn for the phone's light or dark look and theme.
struct AidenWorkspaceArtifactsView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let workspace: AidenWorkspace
    /// The workspace's computer, whose pages these are.
    let owner: AidenRemoteRequestContext

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var model: AidenWorkspaceArtifactsModel
    @State private var opened: AidenWorkspaceArtifactSummary?

    init(coordinator: AidenRemoteCoordinator, workspace: AidenWorkspace, owner: AidenRemoteRequestContext) {
        self.coordinator = coordinator
        self.workspace = workspace
        self.owner = owner
        _model = State(initialValue: AidenWorkspaceArtifactsModel(workspaceId: workspace.id))
    }

    var body: some View {
        // Inline, under the workspace page's own large title.
        AidenLargeTitlePage("Artifacts", subtitle: "\(workspace.name)", titleDisplayMode: .inline) {
            content
        }
        .refreshable { await load() }
        .task(id: routeKey) { await load() }
        .animation(reduceMotion ? nil : .snappy(duration: 0.22), value: model.phase)
        .fullScreenCover(item: $opened) { artifact in
            AidenVisualViewer(
                title: artifact.title,
                loadDocument: { appearance in
                    await model.document(artifact, appearance: appearance, transport: transport())
                })
        }
    }

    @ViewBuilder private var content: some View {
        switch model.phase {
        case .loading:
            AidenSettingsSection {
                ForEach(0..<3, id: \.self) { index in
                    AidenSkeletonRow(titleWidth: [0.58, 0.42, 0.5][index], showsSubtitle: false)
                }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Loading pages")
        case .loaded where model.artifacts.isEmpty:
            AidenSettingsSection(footer: refreshFooter) {
                AidenSettingsRow(
                    icon: "square.on.square",
                    title: "No pages yet",
                    subtitle: "Pages Aiden saves in this workspace show here."
                )
            }
        case .loaded:
            AidenSettingsSection(footer: refreshFooter) {
                ForEach(model.artifacts) { artifact in
                    AidenWorkspaceArtifactRow(artifact: artifact) { opened = artifact }
                }
            }
        case .unavailable(let reason), .failed(let reason):
            AidenSettingsSection {
                AidenSettingsRow(
                    icon: "square.on.square",
                    title: model.phase == .unavailable(reason) ? "No pages here" : "Pages didn't load",
                    subtitle: "\(reason)"
                )
            }
        }
    }

    private var refreshFooter: LocalizedStringKey? {
        var lines: [String] = []
        if model.truncated {
            lines.append(String(localized: "Showing the \(AidenWorkspaceArtifactList.maxArtifacts) newest pages."))
        }
        if let failure = model.refreshFailure { lines.append(failure) }
        return lines.isEmpty ? nil : "\(lines.joined(separator: " "))"
    }

    private var connection: AidenHostConnection? {
        coordinator.hosts.connection(for: owner.instanceId)
    }

    private var route: AidenWorkspaceArtifactsModel.Route {
        AidenWorkspaceArtifactsModel.route(
            host: connection?.server?.host,
            isOnline: connection?.connectionState == .connected && connection?.isRevoked == false
                && coordinator.isLive(owner),
            canReadWorkspaces: connection?.installation.hasNegotiatedAccess(to: .workspaceRead) == true
        )
    }

    /// Changes when the answer to "may the computer be asked" does, so a
    /// reconnect reads the list again.
    private var routeKey: String {
        switch route {
        case .ask: "ask"
        case .offline: "offline"
        case .unavailable(let reason): "unavailable:\(reason)"
        }
    }

    private func transport() -> (any AidenWorkspaceArtifactsTransport)? {
        guard route == .ask else { return nil }
        return try? coordinator.remoteClient(for: owner)
    }

    private func load() async {
        await model.load(route: route, transport: transport())
    }
}

/// One saved page: its title, and how long ago it changed.
private struct AidenWorkspaceArtifactRow: View {
    let artifact: AidenWorkspaceArtifactSummary
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        AidenSettingsRow(icon: "doc.richtext", title: "\(artifact.title)", action: action) {
            TimelineView(.periodic(from: .now, by: 30)) { context in
                Text(AidenInboxDuration.text(since: artifact.updatedAt, now: context.date))
                    .aidenType(.footnote)
                    .monospacedDigit()
                    .foregroundStyle(palette.secondary)
            }
            // The age always shows: a long title wraps around it instead of
            // squeezing it out, since the kit offers the title its width first.
            .fixedSize()
        }
        .accessibilityLabel(Text(verbatim: artifact.title))
        .accessibilityValue(Text(Self.updated(artifact.updatedAt)))
        .accessibilityHint("Opens the page")
    }

    private static func updated(_ date: Date, now: Date = Date()) -> String {
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .full
        return String(localized: "Updated \(formatter.localizedString(for: min(date, now), relativeTo: now))")
    }
}
