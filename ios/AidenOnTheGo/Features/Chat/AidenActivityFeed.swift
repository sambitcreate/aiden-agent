import SwiftUI

struct AidenActivityFeed: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    let timeline: AidenGenerationTimeline
    let active: Bool
    let progressText: String?
    let showsRunningRowsWhenCollapsed: Bool
    var steps: [AidenAgentStep]? = nil
    @State private var isExpanded = false

    private var visibleSteps: [AidenAgentStep] { steps ?? timeline.steps }
    private var rows: [AidenAgentStep] { Array(visibleSteps.suffix(3)) }
    private var isRunning: Bool { active && timeline.status == .running }
    private var compactOnly: Bool { AidenAgentActivityPresentation.isCompactContextOnly(visibleSteps) }
    /// A healthy lone compaction is fully told by its own line in the header, so the
    /// expanded list would only repeat it; progress text still needs the disclosure.
    private var stepInHeader: Bool { compactOnly && timeline.issueCount == 0 }
    private var allowsDisclosure: Bool {
        !stepInHeader || !(progressText ?? "").isEmpty
    }
    private var showsCollapsedTicker: Bool {
        isRunning && (!isExpanded || !allowsDisclosure) && showsRunningRowsWhenCollapsed
    }
    private var headline: String {
        if stepInHeader, let last = visibleSteps.last {
            return AidenAgentActivityPresentation.line(
                for: last,
                stoppedByUser: timeline.isStoppedByUser(last)
            )
        }
        return AidenAgentActivityPresentation.summary(timeline)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: isExpanded && allowsDisclosure ? 4 : 0) {
            header
            if allowsDisclosure, isExpanded {
                VStack(alignment: .leading, spacing: 4) {
                    if !stepInHeader {
                        ForEach(visibleSteps) { step in
                            AidenActivityStepLine(
                                step: step,
                                stoppedByUser: timeline.isStoppedByUser(step),
                                shimmer: isRunning && step.isActive
                            )
                        }
                    }
                    if let progressText, !progressText.isEmpty {
                        Divider()
                            .padding(.vertical, 4)
                        Text("Updates")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(palette.secondary)
                        Text(verbatim: progressText)
                            .font(.caption)
                            .foregroundStyle(palette.secondary)
                            .lineSpacing(3)
                            .textSelection(.enabled)
                            .padding(.top, 1)
                    }
                }
                .padding(.top, 2)
                .transition(.opacity)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .aidenAnimation(.fade, value: timeline.steps.last?.id)
        .onAppear {
            if timeline.issueCount > 0 { isExpanded = true }
        }
    }

    @ViewBuilder
    private var header: some View {
        if allowsDisclosure {
            Button {
                withAidenMotion(.choose, reduceMotion: reduceMotion) {
                    isExpanded.toggle()
                }
            } label: {
                headerRow.contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(headline)
            .accessibilityHint(isExpanded ? "Collapses activity" : "Expands activity")
        } else {
            headerRow
                .accessibilityElement(children: .combine)
                .accessibilityLabel(headline)
        }
    }

    private var headerRow: some View {
        HStack(alignment: showsCollapsedTicker ? .bottom : .center, spacing: 8) {
            Group {
                if showsCollapsedTicker {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(rows) { step in
                            AidenActivityStepLine(
                                step: step,
                                stoppedByUser: timeline.isStoppedByUser(step),
                                shimmer: step.id == rows.last?.id && step.isActive
                            )
                                .frame(height: 24)
                                .id(step.id)
                                .transition(.opacity)
                        }
                    }
                    .frame(height: CGFloat(rows.count) * 24, alignment: .bottom)
                    .clipped()
                    // The ticker sits inside the disclosure button; it opens nothing.
                    .environment(\.aidenOpensWorkspaceFileLinks, false)
                } else {
                    Text(headline)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(palette.secondary)
                        .lineLimit(1)
                        .aidenActivityShimmer(isRunning)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            if timeline.issueCount > 0 {
                Text(timeline.issueCount == 1 ? "1 issue" : "\(timeline.issueCount) issues")
                    .aidenType(.footnote)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.warningText)
            }

            if allowsDisclosure {
                AidenDisclosureMark(isExpanded: isExpanded)
                    .foregroundStyle(palette.secondary)
            }
        }
    }
}

extension EnvironmentValues {
    /// True where a `./relative` link opens the chat's workspace file (a
    /// workspace chat with a folder), so "File written" lines can open it.
    @Entry var aidenOpensWorkspaceFileLinks = false
}

struct AidenActivityStepLine: View {
    @Environment(\.aidenOpensWorkspaceFileLinks) private var opensWorkspaceFileLinks
    @Environment(\.openURL) private var openURL
    let step: AidenAgentStep
    /// The person ended this call with Stop: it reads "stopped" in the neutral tone.
    var stoppedByUser = false
    let shimmer: Bool

    private var fileLink: URL? {
        opensWorkspaceFileLinks ? step.producedFile?.workspaceLink : nil
    }

    var body: some View {
        if let fileLink {
            Button {
                openURL(fileLink)
            } label: {
                AidenActivityStepLineContent(step: step, stoppedByUser: stoppedByUser, shimmer: shimmer)
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(AidenActivityFileLinkButtonStyle())
            .accessibilityHint("Opens the file")
            .accessibilityAction(named: "Open file") { openURL(fileLink) }
        } else {
            AidenActivityStepLineContent(step: step, stoppedByUser: stoppedByUser, shimmer: shimmer)
        }
    }
}

/// Keeps the line's own look and underlines the file name while pressed.
private struct AidenActivityFileLinkButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.environment(\.aidenActivityFileLinkPressed, configuration.isPressed)
    }
}

private extension EnvironmentValues {
    @Entry var aidenActivityFileLinkPressed = false
}

private struct AidenActivityStepLineContent: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenActivityFileLinkPressed) private var pressed
    let step: AidenAgentStep
    var stoppedByUser = false
    let shimmer: Bool

    private var tone: Color {
        switch AidenAgentActivityPresentation.tone(for: step, stoppedByUser: stoppedByUser) {
        case .danger: palette.dangerText
        case .warning: palette.warningText
        case .normal: palette.secondary
        }
    }

    private var symbol: String {
        switch step.status {
        case .failed: return "exclamationmark.circle"
        case .blocked: return "hand.raised"
        case .cancelled: return "minus.circle"
        default: break
        }
        switch step.toolName {
        case "read_file", "list_dir", "find_files": return "doc.text"
        case "edit_file", "write_file": return "pencil"
        case "grep", "search_files", "web_search", "web_fetch": return "magnifyingglass"
        case "run_command", "bash", "shell": return "terminal"
        default: return "circle"
        }
    }

    private var durationText: String? {
        guard let ms = step.durationMs, ms >= 100 else { return nil }
        if ms < 1_000 {
            return String(format: "%.1fs", ms / 1_000)
        }
        return AidenTurnElapsed.format(ms / 1_000)
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
            Image(systemName: symbol)
                .aidenType(.footnote)
                .imageScale(.small)
                .frame(width: 16, alignment: .center)
                .accessibilityHidden(true)

            Text(AidenAgentActivityPresentation.line(for: step, stoppedByUser: stoppedByUser))
                .lineLimit(1)
                .truncationMode(.tail)

            if let file = step.producedFile {
                Text("File \(file.operation) · \(file.relativePath.components(separatedBy: "/").last ?? file.relativePath)")
                    .aidenType(.footnote)
                    .underline(pressed)
                    .lineLimit(1)
                    .accessibilityLabel("File \(file.operation): \(file.relativePath)")
            }

            Spacer(minLength: AidenSpacing.xs)

            if let changes = step.lineChanges, changes.additions > 0 || changes.deletions > 0 {
                AidenLineCounts(additions: changes.additions, deletions: changes.deletions)
                    .aidenType(.footnote)
                    .fixedSize()
            } else if let durationText {
                Text(verbatim: durationText)
                    .aidenType(.footnote)
                    .monospacedDigit()
                    .foregroundStyle(palette.secondary)
                    .fixedSize()
            }
        }
        .aidenType(.control)
        .foregroundStyle(tone)
        .aidenActivityShimmer(shimmer)
        .accessibilityElement(children: .combine)
    }
}

private struct AidenActivityShimmerModifier: ViewModifier {
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenLowPowerMode) private var lowPowerMode
    @Environment(\.aidenTabPresence) private var tabPresence
    @State private var isOnScreen = true
    let active: Bool

    @ViewBuilder
    func body(content: Content) -> some View {
        let shouldAnimate = active && !reduceMotion && !lowPowerMode && tabPresence.isShowing && isOnScreen
        Group {
            if shouldAnimate {
                content.overlay {
                    GeometryReader { proxy in
                        TimelineView(.animation(minimumInterval: 1 / 30)) { context in
                            let cycle = context.date.timeIntervalSinceReferenceDate
                                .truncatingRemainder(dividingBy: 1.8) / 1.8
                            LinearGradient(
                                colors: [.clear, .white.opacity(0.42), .clear],
                                startPoint: .leading,
                                endPoint: .trailing
                            )
                            .frame(width: max(proxy.size.width * 0.55, 36))
                            .offset(x: (proxy.size.width * 1.55 * cycle) - proxy.size.width * 0.55)
                        }
                    }
                    .mask(content)
                    .allowsHitTesting(false)
                }
            } else {
                content
            }
        }
        .onScrollVisibilityChange(threshold: 0.01) { visible in
            if isOnScreen != visible { isOnScreen = visible }
        }
        .onAppear { isOnScreen = true }
        .onDisappear { isOnScreen = false }
    }
}

extension View {
    func aidenActivityShimmer(_ active: Bool) -> some View {
        modifier(AidenActivityShimmerModifier(active: active))
    }
}
