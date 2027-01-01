import SwiftUI

/// The page a workspace's Artifacts row opens: the pages Aiden saved in the
/// workspace, newest first. A row opens its page as a read-only snapshot in
/// the sandboxed viewer, drawn for the phone's light or dark look and theme.
struct AidenWorkspaceArtifactsView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let workspace: AidenWorkspace
    /// The workspace's computer, whose pages these are.
    let owner: AidenRemoteRequestContext

    @Environment(\.aidenPalette) private var palette
    @State private var model: AidenWorkspaceArtifactsModel
    @State private var opened: AidenWorkspaceArtifactSummary?

    init(coordinator: AidenRemoteCoordinator, workspace: AidenWorkspace, owner: AidenRemoteRequestContext) {
        self.coordinator = coordinator
        self.workspace = workspace
        self.owner = owner
        _model = State(initialValue: AidenWorkspaceArtifactsModel(workspaceId: workspace.id))
    }

    var body: some View {
        AidenLargeTitlePage("Artifacts") {
            LazyVStack(alignment: .leading, spacing: 0) { content }
        }
        .refreshable { await load() }
        .task(id: routeKey) { await load() }
        .aidenAnimation(.fade, value: model.phase)
        .fullScreenCover(item: $opened) { artifact in
            AidenVisualViewer(title: artifact.title, loadDocument: { appearance in
                await model.document(artifact, appearance: appearance, transport: transport())
            })
        }
    }

    @ViewBuilder private var content: some View {
        switch model.phase {
        case .loading:
            ForEach(0..<3, id: \.self) { index in
                AidenSkeletonRow(showsIcon: false, titleWidth: [0.58, 0.42, 0.5][index], showsSubtitle: false)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding - AidenSettingsTokens.rowHPadding)
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Loading pages")
        case .loaded where model.artifacts.isEmpty:
            AidenPlainNotice("No pages yet", message: String(localized: "Pages Aiden saves in this workspace show here.")) { EmptyView() }
                .padding(.vertical, AidenSpacing.xxxl)
            footnotes
        case .loaded:
            ForEach(model.artifacts) { artifact in
                AidenWorkspaceArtifactRow(artifact: artifact) { opened = artifact }
            }
            footnotes
        case .unavailable(let reason):
            AidenPlainNotice("No pages here", message: reason) { EmptyView() }
                .padding(.vertical, AidenSpacing.xxxl)
        case .failed(let reason):
            AidenLoadFailureLine("Couldn't load the pages.", reason: reason) { await load() }
        }
    }

    @ViewBuilder private var footnotes: some View {
        if let refreshFooter {
            Text(refreshFooter)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.top, AidenSpacing.m)
                .padding(.horizontal, AidenSettingsTokens.captionHPadding)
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
            isOnline: connection?.connectionState == .connected && connection?.isRevoked == false && coordinator.isLive(owner),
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

    var body: some View {
        TimelineView(.periodic(from: .now, by: 30)) { context in
            Button(action: action) {
                AidenTextRow(title: artifact.title, time: AidenRowTime.text(for: artifact.updatedAt, now: context.date))
            }
            .buttonStyle(AidenTextRowButtonStyle())
        }
        .padding(.horizontal, AidenSettingsTokens.captionHPadding - AidenSpacing.s)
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
