import SwiftUI

/// Resolves safe workspace-relative links for activity steps (written/edited
/// `producedFile` or workspace-relative `read_file` targets).
enum AidenActivityStepFileLink {
    private static let linkPathCharacters = CharacterSet(
        charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~/"
    )

    static func workspaceURL(for rawPath: String) -> URL? {
        let trimmed = rawPath.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              !trimmed.hasPrefix("/"),
              !trimmed.hasPrefix("~") else { return nil }
        let relative = trimmed.hasPrefix("./") ? String(trimmed.dropFirst(2)) : trimmed
        guard !relative.isEmpty,
              let encoded = relative.addingPercentEncoding(withAllowedCharacters: Self.linkPathCharacters) else {
            return nil
        }
        let raw = "./" + encoded
        guard AidenWorkspaceFileLink.path(raw) == relative else { return nil }
        return URL(string: raw)
    }

    static func url(for step: AidenAgentStep) -> URL? {
        if let produced = step.producedFile?.workspaceLink {
            return produced
        }
        guard step.toolName == "read_file", let target = step.target else { return nil }
        return workspaceURL(for: target)
    }

    static func rawPath(for step: AidenAgentStep) -> String? {
        let primary = step.toolName == "read_file" ? step.target : step.detail
        let fallback = step.toolName == "read_file" ? step.detail : step.target
        for candidate in [primary, fallback] {
            if let trimmed = candidate?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty {
                return trimmed
            }
        }
        return nil
    }

    static func displayName(for step: AidenAgentStep) -> String? {
        guard let raw = rawPath(for: step) else { return nil }
        let component = raw.split(separator: "/").last.map(String.init) ?? raw
        return component.isEmpty ? raw : component
    }
}

/// Pure display projector for expanded tool steps: folds consecutive settled
/// `read_file` steps into one calm compact line (`Read A.swift, B.swift, …`)
/// while keeping running, failed, blocked, cancelled, or non-read steps separate.
struct AidenToolStepDisplayRow: Identifiable, Equatable {
    enum Kind: Equatable {
        case step(AidenAgentStep)
        case mergedReads([AidenAgentStep])
    }

    let id: String
    let kind: Kind

    static func project(_ steps: [AidenAgentStep]) -> [Self] {
        var rows: [Self] = []
        rows.reserveCapacity(steps.count)
        for step in steps {
            if isMergeableRead(step), let last = rows.last {
                switch last.kind {
                case .mergedReads(let reads):
                    rows[rows.count - 1] = Self(id: last.id, kind: .mergedReads(reads + [step]))
                    continue
                case .step(let previous) where isMergeableRead(previous):
                    rows[rows.count - 1] = Self(id: last.id, kind: .mergedReads([previous, step]))
                    continue
                default:
                    break
                }
            }
            rows.append(Self(id: step.id, kind: .step(step)))
        }
        return rows
    }

    static func isMergeableRead(_ step: AidenAgentStep) -> Bool {
        step.kind == .tool
            && step.toolName == "read_file"
            && step.status == .completed
            && step.producedFile == nil
    }

    static func isShellCommand(_ step: AidenAgentStep) -> Bool {
        switch step.toolName {
        case "run_command", "bash", "shell": true
        default: false
        }
    }

    /// Returns unique entries in order with parent-folder disambiguation
    /// whenever two distinct paths share the same basename (e.g. `dirA/index.ts`
    /// and `dirB/index.ts`).
    static func disambiguatedReads(for steps: [AidenAgentStep]) -> [(step: AidenAgentStep, name: String)] {
        var unique: [(step: AidenAgentStep, parts: [String], raw: String)] = []
        var seenRaw = Set<String>()
        for step in steps {
            guard let raw = AidenActivityStepFileLink.rawPath(for: step) else { continue }
            let normalized = raw.hasPrefix("./") ? String(raw.dropFirst(2)) : raw
            guard seenRaw.insert(normalized).inserted else { continue }
            let parts = normalized.split(separator: "/").map(String.init)
            unique.append((step, parts.isEmpty ? [normalized] : parts, normalized))
        }
        guard !unique.isEmpty else { return [] }

        var depths = Array(repeating: 1, count: unique.count)
        while true {
            var buckets: [String: [Int]] = [:]
            for index in unique.indices {
                let parts = unique[index].parts
                let label = parts.suffix(depths[index]).joined(separator: "/")
                buckets[label, default: []].append(index)
            }
            var expanded = false
            for indices in buckets.values where indices.count > 1 {
                for index in indices where depths[index] < unique[index].parts.count {
                    depths[index] += 1
                    expanded = true
                }
            }
            if !expanded { break }
        }

        return unique.indices.map { index in
            let entry = unique[index]
            let label = entry.parts.suffix(depths[index]).joined(separator: "/")
            return (entry.step, label.isEmpty ? entry.raw : label)
        }
    }

    static func mergedReadsSummary(for steps: [AidenAgentStep], visibleLimit: Int = 2) -> (display: String, accessibility: String) {
        let names = disambiguatedReads(for: steps).map(\.name)
        guard !names.isEmpty else {
            let fallback = steps.count == 1 ? "Read 1 file" : "Read \(steps.count) files"
            return (fallback, fallback)
        }
        let full = "Read \(names.joined(separator: ", "))"
        if names.count <= visibleLimit {
            return (full, full)
        }
        let truncated = "Read \(names.prefix(visibleLimit).joined(separator: ", ")), …"
        return (truncated, full)
    }
}

struct AidenActivityFeed: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    let timeline: AidenGenerationTimeline
    let active: Bool
    let progressText: String?
    let showsRunningRowsWhenCollapsed: Bool
    var steps: [AidenAgentStep]? = nil
    var onOpenFile: ((URL) -> Void)? = nil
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
        VStack(alignment: .leading, spacing: isExpanded && allowsDisclosure ? AidenSpacing.s : 0) {
            header
            if allowsDisclosure, isExpanded {
                VStack(alignment: .leading, spacing: 6) {
                    if !stepInHeader {
                        ForEach(AidenToolStepDisplayRow.project(visibleSteps)) { row in
                            switch row.kind {
                            case .step(let step):
                                AidenActivityStepLine(
                                    step: step,
                                    stoppedByUser: timeline.isStoppedByUser(step),
                                    shimmer: isRunning && step.isActive,
                                    onOpenFile: onOpenFile
                                )
                            case .mergedReads(let reads):
                                AidenActivityMergedReadsLine(steps: reads, onOpenFile: onOpenFile)
                            }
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
                .padding(.horizontal, AidenSpacing.m)
                .padding(.vertical, AidenSpacing.s)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(palette.softFill, in: RoundedRectangle(cornerRadius: AidenRadius.code, style: .continuous))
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
    /// workspace chat with a folder), so "File written" and `read_file` lines can open it.
    @Entry var aidenOpensWorkspaceFileLinks = false
}

struct AidenActivityStepLine: View {
    @Environment(\.aidenOpensWorkspaceFileLinks) private var opensWorkspaceFileLinks
    @Environment(\.openURL) private var openURL
    let step: AidenAgentStep
    /// The person ended this call with Stop: it reads "stopped" in the neutral tone.
    var stoppedByUser = false
    let shimmer: Bool
    var onOpenFile: ((URL) -> Void)? = nil

    private var fileLink: URL? {
        guard onOpenFile != nil || opensWorkspaceFileLinks else { return nil }
        return AidenActivityStepFileLink.url(for: step)
    }

    private func open(_ url: URL) {
        if let onOpenFile {
            onOpenFile(url)
        } else {
            openURL(url)
        }
    }

    var body: some View {
        if let fileLink {
            Button {
                open(fileLink)
            } label: {
                AidenActivityStepLineContent(
                    step: step,
                    stoppedByUser: stoppedByUser,
                    shimmer: shimmer,
                    isReadFileLink: step.producedFile == nil && step.toolName == "read_file"
                )
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(AidenActivityFileLinkButtonStyle())
            .accessibilityHint("Opens the file")
            .accessibilityAction(named: "Open file") { open(fileLink) }
        } else {
            AidenActivityStepLineContent(step: step, stoppedByUser: stoppedByUser, shimmer: shimmer)
        }
    }
}

/// Compact folded row for consecutive settled `read_file` steps. VoiceOver
/// speaks the full file list while the visual line stays calm and single-line.
struct AidenActivityMergedReadsLine: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenOpensWorkspaceFileLinks) private var opensWorkspaceFileLinks
    @Environment(\.openURL) private var openURL

    let steps: [AidenAgentStep]
    var onOpenFile: ((URL) -> Void)? = nil

    private var summary: (display: String, accessibility: String) {
        AidenToolStepDisplayRow.mergedReadsSummary(for: steps)
    }

    private var linkedFiles: [(name: String, url: URL)] {
        guard onOpenFile != nil || opensWorkspaceFileLinks else { return [] }
        var result: [(name: String, url: URL)] = []
        var seen = Set<URL>()
        for entry in AidenToolStepDisplayRow.disambiguatedReads(for: steps) {
            guard let url = AidenActivityStepFileLink.url(for: entry.step),
                  seen.insert(url).inserted else { continue }
            result.append((entry.name, url))
        }
        return result
    }

    private var totalDurationText: String? {
        let total = steps.compactMap(\.durationMs).reduce(0, +)
        guard total >= 100 else { return nil }
        if total < 1_000 {
            return String(format: "%.1fs", total / 1_000)
        }
        return AidenTurnElapsed.format(total / 1_000)
    }

    private func open(_ url: URL) {
        if let onOpenFile {
            onOpenFile(url)
        } else {
            openURL(url)
        }
    }

    var body: some View {
        let links = linkedFiles
        if links.count == 1, let only = links.first {
            Button {
                open(only.url)
            } label: {
                rowContent
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(AidenActivityFileLinkButtonStyle())
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(summary.accessibility)
            .accessibilityHint("Opens \(only.name)")
            .accessibilityAction(named: "Open \(only.name)") { open(only.url) }
        } else if links.count > 1 {
            Menu {
                ForEach(links, id: \.url) { item in
                    Button(item.name) { open(item.url) }
                }
            } label: {
                rowContent
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(summary.accessibility)
            .accessibilityHint("Choose a file to open")
        } else {
            rowContent
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(summary.accessibility)
        }
    }

    private var rowContent: some View {
        HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
            Image(systemName: "doc.text")
                .aidenType(.footnote)
                .imageScale(.small)
                .frame(width: 16, alignment: .center)
                .accessibilityHidden(true)

            Text(verbatim: summary.display)
                .lineLimit(1)
                .truncationMode(.tail)

            Spacer(minLength: AidenSpacing.xs)

            if let totalDurationText {
                Text(verbatim: totalDurationText)
                    .aidenType(.footnote)
                    .monospacedDigit()
                    .foregroundStyle(palette.secondary)
                    .fixedSize()
            }
        }
        .aidenType(.control)
        .foregroundStyle(palette.secondary)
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
    var isReadFileLink = false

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

    private var lineText: Text {
        let full = AidenAgentActivityPresentation.line(for: step, stoppedByUser: stoppedByUser)
        if AidenToolStepDisplayRow.isShellCommand(step),
           step.status != .pending,
           let command = step.detail ?? step.target,
           !command.isEmpty,
           full.hasSuffix(" " + command) {
            let prefix = String(full.dropLast(command.count))
            return Text("\(Text(verbatim: prefix))\(Text(verbatim: command).fontDesign(.monospaced))")
        }
        if isReadFileLink {
            return Text(verbatim: full).underline(pressed)
        }
        return Text(verbatim: full)
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
            Image(systemName: symbol)
                .aidenType(.footnote)
                .imageScale(.small)
                .frame(width: 16, alignment: .center)
                .accessibilityHidden(true)

            lineText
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
    @Environment(\.scenePhase) private var scenePhase
    @State private var isMounted = true
    @State private var isScrollVisible = true
    let active: Bool

    @ViewBuilder
    func body(content: Content) -> some View {
        let shouldAnimate = active
            && !reduceMotion
            && !lowPowerMode
            && tabPresence.isShowing
            && scenePhase == .active
            && isMounted
            && isScrollVisible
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
            if isScrollVisible != visible { isScrollVisible = visible }
        }
        .onAppear { isMounted = true }
        .onDisappear { isMounted = false }
    }
}

extension View {
    func aidenActivityShimmer(_ active: Bool) -> some View {
        modifier(AidenActivityShimmerModifier(active: active))
    }
}
