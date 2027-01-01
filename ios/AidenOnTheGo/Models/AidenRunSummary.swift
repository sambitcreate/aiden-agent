import Foundation

/// A settled coding run's work, folded into one line above its answer: every
/// row up to the run's last tool row (its reads, commands, edits, and the
/// thinking and passing remarks between them), headed by how long it took and
/// what it did. Display only: the rows and the timeline behind them are unchanged.
struct AidenRunFold: Equatable {
    /// The run's scope plus a fixed suffix, apart from its tool groups' IDs.
    let id: String
    /// Visible quiet headline ("Worked for 2m 14s, 7 steps"), or the activity
    /// summary alone when the Mac reported no duration.
    let headline: String
    /// Full activity summary ("Explored 3 files, edited 2 files, ran 2 commands")
    /// preserved for VoiceOver so detail is never lost.
    let detailSummary: String
    let failureCount: Int
    /// The rows the line hides, in order.
    let folded: [AidenChronologicalRow]
    /// The rows after it: the answer, and anything a fold must not hide.
    let rest: [AidenChronologicalRow]

    /// Folds `rows` of a settled reply, or returns nil when folding saves
    /// nothing or would hide something the person needs to see. `workedSeconds`
    /// comes only from the Mac's timeline (`AidenTurnElapsed`); without it the
    /// line names the work alone.
    static func make(
        rows: [AidenChronologicalRow],
        workedSeconds: TimeInterval?,
        scope: String
    ) -> AidenRunFold? {
        // The fold runs over the leading reads, thoughts and remarks, and ends
        // at the last tool row before anything else: a visual, an image, a
        // recording or an answered question stays in view.
        var lastToolIndex: Int?
        scan: for (index, row) in rows.enumerated() {
            switch row.kind {
            case .tool: lastToolIndex = index
            case .text, .reasoning: continue
            default: break scan
            }
        }
        guard let lastToolIndex else { return nil }
        let folded = Array(rows[...lastToolIndex])
        let steps = folded.filter { $0.kind == .tool }.flatMap(\.steps)
        // A step that still asks the person is never folded away.
        guard !steps.contains(where: { $0.status == .awaitingApproval }) else { return nil }
        let hasProse = folded.contains { $0.kind != .tool }
        guard steps.count >= AidenToolStepGroup.minimumStepCount || (!steps.isEmpty && hasProse) else { return nil }

        let summary = AidenAgentActivityPresentation.summary(toolSteps: steps, running: false, separatesStopped: true)
        let stepCountLabel = steps.count == 1
            ? String(localized: "1 step")
            : String(localized: "\(steps.count) steps")
        let headline = workedSeconds.map {
            String(
                localized: "Worked for \(AidenTurnElapsed.format($0)), \(stepCountLabel)",
                comment: "A settled run's folded line: its time, then step count"
            )
        } ?? summary
        return AidenRunFold(
            id: scope.isEmpty ? "run" : "\(scope)/run",
            headline: headline,
            detailSummary: summary,
            failureCount: steps.filter { $0.status == .failed }.count,
            folded: folded,
            rest: Array(rows[(lastToolIndex + 1)...])
        )
    }

    /// One element: the headline, the full summary when different, how many
    /// failed, and whether it is open.
    func accessibilityLabel(isExpanded: Bool) -> String {
        var parts = [headline]
        if detailSummary != headline { parts.append(detailSummary) }
        if failureCount > 0 { parts.append(String(localized: "\(failureCount) failed")) }
        parts.append(isExpanded ? String(localized: "expanded") : String(localized: "collapsed"))
        return parts.joined(separator: ", ")
    }
}

/// The files one run edited, from its timeline: what this run did, not the
/// state of the working tree, which may hold other changes too.
struct AidenRunChanges: Equatable {
    /// In the order the run first touched them, each path once.
    let files: [AidenRunChangedFile]

    var isEmpty: Bool { files.isEmpty }

    /// Completed `edit_file` steps add up per file. A `write_file` replaces
    /// the file whole, so its counts replace what came before it. A blocked or
    /// cancelled step never ran, and a failed one changed nothing, so none of
    /// them count.
    /// The card follows the chat's latest reply alone: an older run's edits may
    /// be committed or overwritten since, and Commit there would mislead. Nil
    /// when that reply edited nothing.
    static func latest(in messages: [AidenChatMessage]) -> (messageId: String, changes: AidenRunChanges)? {
        guard let reply = messages.last(where: { $0.role == .assistant }) else { return nil }
        let changes = from(timeline: reply.timeline)
        return changes.isEmpty ? nil : (reply.id, changes)
    }

    static func from(timeline: AidenGenerationTimeline?) -> AidenRunChanges {
        guard let timeline else { return AidenRunChanges(files: []) }
        var order: [String] = []
        var totals: [String: (additions: Int, deletions: Int)] = [:]
        for step in timeline.steps {
            guard step.kind == .tool, step.status == .completed,
                  let tool = step.toolName, tool == "edit_file" || tool == "write_file",
                  let path = step.target?.trimmingCharacters(in: .whitespaces), !path.isEmpty,
                  let changes = step.lineChanges else { continue }
            if totals[path] == nil { order.append(path) }
            if tool == "write_file" {
                totals[path] = (changes.additions, changes.deletions)
            } else {
                let previous = totals[path] ?? (0, 0)
                totals[path] = (previous.additions + changes.additions, previous.deletions + changes.deletions)
            }
        }
        return AidenRunChanges(files: order.compactMap { path in
            totals[path].map { AidenRunChangedFile(path: path, additions: $0.additions, deletions: $0.deletions) }
        })
    }
}

/// The line above a running chat's composer: the task the run is on and how
/// far through its list it is. Nil when no run is working, the run keeps no
/// task list, or no task is in progress. The task list is durable, so a run
/// that was stopped or dropped can leave a task marked in progress; an idle
/// chat then keeps the plain task chip rather than a working line.
enum AidenRunStatusLine {
    static func text(_ progress: AidenRemoteChatTaskProgress?, isRunning: Bool) -> String? {
        guard isRunning, let progress, progress.isAvailable,
              let active = AidenProgressPresentation.activeTask(progress) else { return nil }
        let tasks = AidenProgressPresentation.visibleTasks(progress)
        let completed = AidenProgressPresentation.completedTaskCount(progress)
        let title = active.activeForm ?? active.subject
        return String(localized: "\(title) · \(completed) of \(tasks.count)")
    }
}
