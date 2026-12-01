package sbtbiswas.AidenOnTheGo.features.chat

import sbtbiswas.AidenOnTheGo.models.AidenAgentActivityPresentation
import sbtbiswas.AidenOnTheGo.models.AidenAgentStep
import sbtbiswas.AidenOnTheGo.models.AidenAgentStepStatus
import sbtbiswas.AidenOnTheGo.models.AidenChatMessage
import sbtbiswas.AidenOnTheGo.models.AidenChatProgressAvailability
import sbtbiswas.AidenOnTheGo.models.AidenChatRole
import sbtbiswas.AidenOnTheGo.models.AidenChatTaskProgress
import sbtbiswas.AidenOnTheGo.models.AidenChatTaskStatus
import sbtbiswas.AidenOnTheGo.models.AidenChronologicalRow
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimeline
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimelineStatus
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace

/**
 * A settled coding run's work, folded into one line above its answer: every
 * row up to the run's last tool row (its reads, commands, edits, and the
 * thinking and passing remarks between them), headed by how long it took and
 * what it did. Display only: the rows and the timeline behind them are unchanged.
 */
data class AidenRunFold(
    /** The reply's scope plus a fixed suffix, apart from any row's id. */
    val id: String,
    /** What the run did: "Explored 3 files, edited 2 files, ran 2 commands". */
    val summary: String,
    /**
     * How long it took, as "2m 14s", or null without the Mac's timeline. The
     * header joins the two through a string resource, so the line localizes.
     */
    val workedLabel: String?,
    val failureCount: Int,
    /** The rows the line hides, in order. */
    val folded: List<AidenChronologicalRow>,
    /** The rows after it: the answer, and anything a fold must not hide. */
    val rest: List<AidenChronologicalRow>
) {
    companion object {
        /** Fewer bare steps than this read fine as they are. */
        const val MINIMUM_STEP_COUNT = 2

        /**
         * Folds [rows] of a settled reply, or returns null when folding saves
         * nothing or would hide something the person needs to see. [workedSeconds]
         * comes only from the Mac's timeline ([AidenTurnElapsed]); without it the
         * line names the work alone.
         */
        fun make(rows: List<AidenChronologicalRow>, workedSeconds: Double?, scope: String): AidenRunFold? {
            // The fold runs over the leading reads, thoughts and remarks, and ends at
            // the last tool row before anything else: a visual, an image, a recording
            // or an answered question stays in view.
            var lastToolIndex = -1
            for ((index, row) in rows.withIndex()) {
                when (row.kind) {
                    AidenChronologicalRow.Kind.TOOL -> lastToolIndex = index
                    AidenChronologicalRow.Kind.TEXT, AidenChronologicalRow.Kind.REASONING -> Unit
                    else -> break
                }
            }
            if (lastToolIndex < 0) return null
            val folded = rows.subList(0, lastToolIndex + 1).toList()
            val steps = folded.filter { it.kind == AidenChronologicalRow.Kind.TOOL }.flatMap { it.steps }
            // A step that still asks the person is never folded away.
            if (steps.any { it.status == AidenAgentStepStatus.AWAITING_APPROVAL }) return null
            val hasProse = folded.any { it.kind != AidenChronologicalRow.Kind.TOOL }
            if (steps.size < MINIMUM_STEP_COUNT && (steps.isEmpty() || !hasProse)) return null

            val summary = AidenAgentActivityPresentation.summary(
                AidenGenerationTimeline(
                    version = 3,
                    generationId = scope,
                    status = AidenGenerationTimelineStatus.COMPLETED,
                    startedAt = 0.0,
                    steps = steps
                )
            )
            return AidenRunFold(
                id = if (scope.isEmpty()) "run" else "$scope/run",
                summary = summary,
                workedLabel = workedSeconds?.let { AidenTurnElapsed.format(it) },
                failureCount = steps.count { it.status == AidenAgentStepStatus.FAILED },
                folded = folded,
                rest = rows.subList(lastToolIndex + 1, rows.size).toList()
            )
        }
    }
}

/** One file a run edited, with the lines its edits added and removed. */
data class AidenRunChangedFile(val path: String, val additions: Int, val deletions: Int)

/**
 * The files one run edited, from its timeline: what this run did, not the
 * state of the working tree, which may hold other changes too.
 */
data class AidenRunChanges(
    /** In the order the run first touched them, each path once. */
    val files: List<AidenRunChangedFile>
) {
    val isEmpty: Boolean get() = files.isEmpty()

    /** The reply a card follows, with what it changed. */
    data class Latest(val messageId: String, val changes: AidenRunChanges)

    companion object {
        /**
         * The card follows the chat's latest reply alone: an older run's edits may
         * be committed or overwritten since, and Commit there would mislead. Null
         * when that reply edited nothing.
         */
        fun latest(messages: List<AidenChatMessage>): Latest? {
            val reply = messages.lastOrNull { it.role == AidenChatRole.ASSISTANT } ?: return null
            val changes = from(reply.timeline)
            return if (changes.isEmpty) null else Latest(reply.id, changes)
        }

        /**
         * The card needs a workspace folder whose tree may still hold the edits. Once
         * the Mac reports it clean (after a commit, here or on the Mac) Commit has
         * nothing to offer and the card goes. A tree the Mac has not counted keeps it.
         */
        fun mayHoldEdits(workspace: AidenWorkspace?): Boolean =
            workspace?.hasFolder == true && workspace.git?.uncommitted != 0

        /**
         * Completed `edit_file` steps add up per file. A `write_file` replaces the
         * file whole, so its counts replace what came before it. A blocked or
         * cancelled step never ran, and a failed one changed nothing, so none of
         * them count.
         */
        fun from(timeline: AidenGenerationTimeline?): AidenRunChanges {
            if (timeline == null) return AidenRunChanges(emptyList())
            val totals = LinkedHashMap<String, Pair<Int, Int>>()
            for (step in timeline.steps) {
                if (step.kind != AidenAgentStep.Kind.TOOL || step.status != AidenAgentStepStatus.COMPLETED) continue
                val tool = step.toolName
                if (tool != "edit_file" && tool != "write_file") continue
                val path = step.target?.trim().orEmpty()
                val changes = step.lineChanges ?: continue
                if (path.isEmpty()) continue
                totals[path] = if (tool == "write_file") {
                    changes.additions to changes.deletions
                } else {
                    val previous = totals[path] ?: (0 to 0)
                    (previous.first + changes.additions) to (previous.second + changes.deletions)
                }
            }
            return AidenRunChanges(totals.map { (path, counts) -> AidenRunChangedFile(path, counts.first, counts.second) })
        }
    }
}

/**
 * The line above a running chat's composer: the task the run is on and how
 * far through its list it is. Null when no run is working, the run keeps no
 * task list, or no task is in progress. The task list is durable, so a run
 * that was stopped or dropped can leave a task marked in progress; an idle
 * chat then keeps the plain task chip rather than a working line.
 */
data class AidenRunStatusLine(val title: String, val completed: Int, val total: Int) {
    companion object {
        fun from(progress: AidenChatTaskProgress?, isRunning: Boolean): AidenRunStatusLine? {
            if (!isRunning || progress?.availability != AidenChatProgressAvailability.READY) return null
            val tasks = progress.tasks.filter { it.status != AidenChatTaskStatus.DELETED }
            val active = tasks.firstOrNull { it.status == AidenChatTaskStatus.IN_PROGRESS } ?: return null
            return AidenRunStatusLine(
                title = active.activeForm?.takeIf { it.isNotBlank() } ?: active.subject,
                completed = tasks.count { it.status == AidenChatTaskStatus.COMPLETED },
                total = tasks.size
            )
        }
    }
}
