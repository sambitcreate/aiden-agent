package sbtbiswas.AidenOnTheGo.features.chat

import sbtbiswas.AidenOnTheGo.models.AidenAgentActivityPresentation
import sbtbiswas.AidenOnTheGo.models.AidenAgentStep
import sbtbiswas.AidenOnTheGo.models.AidenAgentStepStatus
import sbtbiswas.AidenOnTheGo.models.AidenChatMessage
import sbtbiswas.AidenOnTheGo.models.AidenChatRole
import sbtbiswas.AidenOnTheGo.models.AidenChronologicalRow
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimeline
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimelineStatus

/**
 * A settled coding run's work, folded into one line above its answer: every
 * row up to the run's last tool row (its reads, commands, edits, and the
 * thinking and passing remarks between them), headed by how long it took and
 * what it did. Display only: the rows and the timeline behind them are unchanged.
 */
data class AidenRunFold(
    /** The reply's scope plus a fixed suffix, apart from any row's id. */
    val id: String,
    /** "Worked 2m 14s · Explored 3 files, edited 2 files, ran 2 commands". */
    val headline: String,
    val failureCount: Int,
    /** The rows the line hides, in order. */
    val folded: List<AidenChronologicalRow>,
    /** The rows after it: the answer, and anything a fold must not hide. */
    val rest: List<AidenChronologicalRow>
) {
    /** One element: the headline, how many failed, and whether it is open. */
    fun accessibilityLabel(expanded: Boolean): String = buildList {
        add(headline)
        if (failureCount > 0) add("$failureCount failed")
        add(if (expanded) "expanded" else "collapsed")
    }.joinToString(", ")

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
            val headline = workedSeconds?.let { "Worked ${AidenTurnElapsed.format(it)} · $summary" } ?: summary
            return AidenRunFold(
                id = if (scope.isEmpty()) "run" else "$scope/run",
                headline = headline,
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
