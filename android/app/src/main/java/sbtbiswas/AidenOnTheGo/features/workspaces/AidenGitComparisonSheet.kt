package sbtbiswas.AidenOnTheGo.features.workspaces

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.CloudOff
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.shared.AidenStillBottomSheet
import sbtbiswas.AidenOnTheGo.models.AidenGitComparison
import sbtbiswas.AidenOnTheGo.models.AidenGitDiff
import sbtbiswas.AidenOnTheGo.models.AidenGitFile
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.ui.theme.AidenButtonDefaults
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.rememberAidenFullSheetState

/** One changed file in a branch comparison, with its diff once loaded. */
data class AidenGitComparisonFile(
    val file: AidenGitFile,
    val diff: AidenGitDiff? = null
)

/** The comparison between a base branch and the current branch, as the sheet renders it. */
data class AidenGitComparisonData(
    val comparisonId: String,
    val base: String,
    val head: String,
    val files: List<AidenGitComparisonFile>
) {
    val reviewFiles: List<AidenGitReviewFile>
        get() = files.map { AidenGitReviewFile.from(it.file) }

    val totals: AidenGitReviewRules.LineTotals?
        get() = AidenGitReviewRules.totals(reviewFiles)

    companion object {
        fun from(comparison: AidenGitComparison, diffs: Map<String, AidenGitDiff> = emptyMap()): AidenGitComparisonData =
            AidenGitComparisonData(
                comparisonId = comparison.comparisonId,
                base = comparison.base,
                head = comparison.head,
                files = comparison.files.map { file -> AidenGitComparisonFile(file, diffs[file.id]) }
            )
    }
}

/**
 * Loads a branch comparison and its per-file diffs for [AidenGitComparisonSheet].
 *
 * The primary call names the branches; a transporter may return each file's diff
 * with the comparison, or implement [loadComparisonFileDiff] to load one lazily
 * when a file row is expanded.
 */
interface AidenGitComparisonTransport {
    suspend fun loadComparisonDiff(
        workspaceId: String,
        baseRef: String,
        headRef: String
    ): AidenGitComparisonData

    suspend fun loadComparisonFileDiff(
        workspaceId: String,
        comparisonId: String,
        fileId: String
    ): AidenGitDiff? = null
}

/** UI state for the comparison sheet; pure Kotlin so JVM tests drive every transition. */
data class AidenGitComparisonState(
    val isLoading: Boolean = true,
    val data: AidenGitComparisonData? = null,
    val errorMessage: String? = null,
    val expandedFileIds: Set<String> = emptySet(),
    val loadingDiffIds: Set<String> = emptySet(),
    val missingDiffIds: Set<String> = emptySet(),
    val fileDiffErrors: Map<String, String> = emptyMap()
)

/** Loads, retries and expands a comparison without tying the state machine to Compose. */
class AidenGitComparisonController(
    private val transport: AidenGitComparisonTransport,
    private val workspaceId: String,
    private val baseRef: String,
    private val headRef: String,
    private val fallbackErrorMessage: String,
    private val fileDiffFallbackErrorMessage: String = fallbackErrorMessage
) {
    private val mutableState = MutableStateFlow(AidenGitComparisonState())
    val state: StateFlow<AidenGitComparisonState> = mutableState.asStateFlow()
    val currentState: AidenGitComparisonState get() = mutableState.value

    suspend fun load() {
        mutableState.update { it.copy(isLoading = true, errorMessage = null) }
        try {
            val data = transport.loadComparisonDiff(workspaceId, baseRef, headRef)
            val knownIds = data.files.mapTo(HashSet()) { it.file.id }
            mutableState.update { current ->
                current.copy(
                    isLoading = false,
                    data = data,
                    errorMessage = null,
                    expandedFileIds = current.expandedFileIds.filterTo(LinkedHashSet()) { it in knownIds },
                    loadingDiffIds = emptySet(),
                    missingDiffIds = current.missingDiffIds.filterTo(LinkedHashSet()) { it in knownIds },
                    fileDiffErrors = current.fileDiffErrors.filterKeys { it in knownIds }
                )
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            mutableState.update { current ->
                current.copy(
                    isLoading = false,
                    errorMessage = error.localizedMessage?.takeIf { it.isNotBlank() } ?: fallbackErrorMessage
                )
            }
        }
    }

    suspend fun retry() = load()

    suspend fun toggleFile(fileId: String) {
        val current = mutableState.value
        val data = current.data ?: return
        val entry = data.files.firstOrNull { it.file.id == fileId } ?: return
        if (fileId in current.expandedFileIds) {
            mutableState.update { it.copy(expandedFileIds = it.expandedFileIds - fileId) }
            return
        }
        if (entry.diff != null) {
            mutableState.update {
                it.copy(
                    expandedFileIds = it.expandedFileIds + fileId,
                    missingDiffIds = it.missingDiffIds - fileId,
                    fileDiffErrors = it.fileDiffErrors - fileId
                )
            }
            return
        }
        beginDiffLoad(entry)
        loadFileDiff(entry, data)
    }

    suspend fun retryFileDiff(fileId: String) {
        val current = mutableState.value
        val data = current.data ?: return
        val entry = data.files.firstOrNull { it.file.id == fileId } ?: return
        if (entry.diff != null) {
            mutableState.update {
                it.copy(
                    missingDiffIds = it.missingDiffIds - fileId,
                    fileDiffErrors = it.fileDiffErrors - fileId
                )
            }
            return
        }
        beginDiffLoad(entry)
        loadFileDiff(entry, data)
    }

    private fun beginDiffLoad(entry: AidenGitComparisonFile) {
        val fileId = entry.file.id
        mutableState.update {
            it.copy(
                expandedFileIds = it.expandedFileIds + fileId,
                loadingDiffIds = it.loadingDiffIds + fileId,
                missingDiffIds = it.missingDiffIds - fileId,
                fileDiffErrors = it.fileDiffErrors - fileId
            )
        }
    }

    private suspend fun loadFileDiff(entry: AidenGitComparisonFile, data: AidenGitComparisonData) {
        val fileId = entry.file.id
        try {
            val loaded = transport.loadComparisonFileDiff(workspaceId, data.comparisonId, fileId)
            val current = mutableState.value.data
            if (current == null || current.comparisonId != data.comparisonId) return
            if (loaded != null) {
                mutableState.update { latest ->
                    val latestData = latest.data
                    if (latestData == null || latestData.comparisonId != data.comparisonId) {
                        latest
                    } else {
                        val updatedFiles = latestData.files.map { candidate ->
                            if (candidate.file.id == fileId) candidate.copy(diff = loaded) else candidate
                        }
                        latest.copy(
                            data = latestData.copy(files = updatedFiles),
                            loadingDiffIds = latest.loadingDiffIds - fileId,
                            missingDiffIds = latest.missingDiffIds - fileId
                        )
                    }
                }
            } else {
                mutableState.update { latest ->
                    if (latest.data?.comparisonId != data.comparisonId) {
                        latest
                    } else {
                        latest.copy(
                            loadingDiffIds = latest.loadingDiffIds - fileId,
                            missingDiffIds = latest.missingDiffIds + fileId
                        )
                    }
                }
            }
        } catch (error: CancellationException) {
            mutableState.update { latest ->
                if (latest.data?.comparisonId == data.comparisonId) {
                    latest.copy(loadingDiffIds = latest.loadingDiffIds - fileId)
                } else {
                    latest
                }
            }
            throw error
        } catch (error: Exception) {
            mutableState.update { latest ->
                if (latest.data?.comparisonId != data.comparisonId) {
                    latest
                } else {
                    latest.copy(
                        loadingDiffIds = latest.loadingDiffIds - fileId,
                        fileDiffErrors = latest.fileDiffErrors + (
                            fileId to (error.localizedMessage?.takeIf { it.isNotBlank() } ?: fileDiffFallbackErrorMessage)
                            )
                    )
                }
            }
        }
    }
}

/** One line of a unified diff, ported from iOS `AidenGitDiffLine`. */
internal data class AidenGitDiffLine(val kind: Kind, val raw: String) {
    enum class Kind { HEADER, HUNK, ADDED, REMOVED, CONTEXT }

    /** The line as the computer sent it, marker included. */
    val body: String
        get() = when (kind) {
            Kind.ADDED, Kind.REMOVED, Kind.CONTEXT ->
                if (raw.startsWith("+") || raw.startsWith("-") || raw.startsWith(" ")) raw.drop(1) else raw
            Kind.HEADER, Kind.HUNK -> raw
        }

    /** The text shown for the line: symbols keep the marker, color-only drops it. */
    fun displayText(markersSymbols: Boolean): String = if (markersSymbols) raw else body

    companion object {
        fun parse(diff: String): List<AidenGitDiffLine> {
            val lines = diff.split('\n').toMutableList()
            if (lines.lastOrNull() == "") lines.removeAt(lines.lastIndex)
            var hunk: HunkBudget? = null
            return lines.map { line ->
                val kind = classify(line, inHunk = hunk != null)
                when (kind) {
                    Kind.HUNK -> hunk = HunkBudget(line)
                    Kind.HEADER -> hunk = null
                    else -> {
                        // A hunk ends once its declared lines are used up, so the next
                        // file's "---" and "+++" read as headers even without a
                        // "diff --git" line between files.
                        hunk?.consume(kind, isMarker = line.startsWith("\\"))
                        if (hunk?.isSpent == true) hunk = null
                    }
                }
                AidenGitDiffLine(kind = kind, raw = line)
            }
        }

        /** The old and new line counts a hunk header declares; unreadable counts never run out. */
        private class HunkBudget(header: String) {
            private var old: Int? = null
            private var new: Int? = null

            init {
                // "@@ -a[,b] +c[,d] @@": a missing count means one line.
                val fields = header.split(' ')
                fun count(prefix: Char): Int? {
                    val field = fields.firstOrNull { it.firstOrNull() == prefix && it.length > 1 } ?: return null
                    val parts = field.drop(1).split(',')
                    if (parts.size > 2 || parts[0].toIntOrNull() == null) return null
                    return if (parts.size == 2) parts[1].toIntOrNull() else 1
                }
                old = count('-')
                new = count('+')
                if (old == null || new == null) {
                    old = null
                    new = null
                }
            }

            fun consume(kind: Kind, isMarker: Boolean) {
                val oldCount = old ?: return
                val newCount = new ?: return
                if (isMarker) return
                when (kind) {
                    Kind.REMOVED -> old = oldCount - 1
                    Kind.ADDED -> new = newCount - 1
                    Kind.CONTEXT -> {
                        old = oldCount - 1
                        new = newCount - 1
                    }
                    Kind.HEADER, Kind.HUNK -> Unit
                }
            }

            val isSpent: Boolean
                get() {
                    val oldCount = old ?: return false
                    val newCount = new ?: return false
                    return oldCount <= 0 && newCount <= 0
                }
        }

        private val headerPrefixes = listOf(
            "--- ", "+++ ", "index ", "new file mode", "deleted file mode", "old mode", "new mode",
            "similarity index", "dissimilarity index", "rename from", "rename to", "copy from", "copy to", "Binary files"
        )

        /** "+++" and "---" before a hunk name the files; inside a hunk they are ordinary changed lines. */
        private fun classify(line: String, inHunk: Boolean): Kind {
            if (line.startsWith("@@")) return Kind.HUNK
            if (line.startsWith("diff --git ")) return Kind.HEADER
            if (!inHunk && headerPrefixes.any { line.startsWith(it) }) return Kind.HEADER
            if (line.startsWith("+")) return Kind.ADDED
            if (line.startsWith("-")) return Kind.REMOVED
            return Kind.CONTEXT
        }
    }
}

/** Fill for one diff line, matching iOS `AidenGitDiffText`: soft success, danger and accent washes. */
internal fun aidenGitDiffFill(kind: AidenGitDiffLine.Kind, palette: AidenPalette): Color = when (kind) {
    AidenGitDiffLine.Kind.ADDED -> palette.success.copy(alpha = 0.16f)
    AidenGitDiffLine.Kind.REMOVED -> palette.danger.copy(alpha = 0.14f)
    AidenGitDiffLine.Kind.HUNK -> palette.accent.copy(alpha = 0.10f)
    AidenGitDiffLine.Kind.HEADER, AidenGitDiffLine.Kind.CONTEXT -> Color.Transparent
}

/** Text color for one diff line, matching iOS `AidenGitDiffText`. */
internal fun aidenGitDiffInk(kind: AidenGitDiffLine.Kind, palette: AidenPalette): Color = when (kind) {
    AidenGitDiffLine.Kind.HEADER, AidenGitDiffLine.Kind.HUNK -> palette.secondary
    AidenGitDiffLine.Kind.ADDED, AidenGitDiffLine.Kind.REMOVED, AidenGitDiffLine.Kind.CONTEXT -> palette.foreground
}

/** The exact text drawn for a diff line under the appearance diff-marker setting. */
internal fun aidenGitDiffDisplayLine(line: AidenGitDiffLine, markersSymbols: Boolean): String =
    line.displayText(markersSymbols).ifEmpty { " " }

/** Semantic palette color for a changed file's status label. */
internal fun aidenGitChangeToneColor(change: AidenGitReviewFile.Change, palette: AidenPalette): Color = when (change.tone) {
    AidenGitReviewTone.NEUTRAL -> palette.secondary
    AidenGitReviewTone.SUCCESS -> palette.successText
    AidenGitReviewTone.DANGER -> palette.dangerText
    AidenGitReviewTone.WARNING -> palette.warningText
}

/** Monospaced diff line matching iOS `AidenGitDiffText`, filling the width with its semantic wash. */
@Composable
internal fun AidenGitDiffLineRow(line: AidenGitDiffLine, modifier: Modifier = Modifier) {
    val palette = AidenTheme.palette
    val markersSymbols = AidenTheme.config.diffMarkersSymbols
    val label = when (line.kind) {
        AidenGitDiffLine.Kind.ADDED -> stringResource(R.string.git_diff_line_added_cd, line.body)
        AidenGitDiffLine.Kind.REMOVED -> stringResource(R.string.git_diff_line_removed_cd, line.body)
        else -> line.body
    }
    Text(
        text = aidenGitDiffDisplayLine(line, markersSymbols),
        style = MaterialTheme.typography.bodySmall,
        fontFamily = FontFamily.Monospace,
        fontSize = 12.sp,
        lineHeight = 18.sp,
        color = aidenGitDiffInk(line.kind, palette),
        modifier = modifier
            .fillMaxWidth()
            .background(aidenGitDiffFill(line.kind, palette))
            .padding(horizontal = 16.dp, vertical = 1.dp)
            .clearAndSetSemantics { contentDescription = label }
    )
}

/**
 * A file's diff in monospaced type, long lines wrapping to the screen: added and
 * removed lines in soft success and danger fills, hunk headers in a soft accent.
 * Appearance's diff marker setting decides whether the "+" and "−" stay at the
 * start of each line; screen readers always hear the change.
 */
@Composable
fun AidenGitDiffText(
    diff: AidenGitDiff,
    modifier: Modifier = Modifier,
    showTruncatedNotice: Boolean = true
) {
    val palette = AidenTheme.palette
    val lines = remember(diff.diff) { AidenGitDiffLine.parse(diff.diff) }
    Column(
        modifier = modifier
            .background(palette.canvas)
            .verticalScroll(rememberScrollState())
            .padding(vertical = 8.dp)
    ) {
        if (lines.isEmpty()) {
            Text(
                text = stringResource(R.string.git_diff_no_changes),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                modifier = Modifier.padding(16.dp)
            )
        }
        lines.forEachIndexed { index, line ->
            key(index) { AidenGitDiffLineRow(line) }
        }
        if (diff.truncated && showTruncatedNotice) {
            Text(
                text = stringResource(R.string.git_diff_truncated_phone),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                modifier = Modifier.padding(16.dp)
            )
        }
    }
}

/** Default transport for hosts that only expose the comparison summary. */
internal class AidenRemoteGitComparisonTransport(
    private val client: AidenRemoteClient,
    private val missingComparisonMessage: String
) : AidenGitComparisonTransport {
    override suspend fun loadComparisonDiff(
        workspaceId: String,
        baseRef: String,
        headRef: String
    ): AidenGitComparisonData {
        val result = client.compareGit(workspaceId, baseRef)
        val comparison = result.comparison ?: error(missingComparisonMessage)
        return AidenGitComparisonData.from(comparison)
    }
}

/**
 * Branch comparison viewer matching iOS `AidenWorkspaceGitView`'s comparison sheet
 * and `AidenGitDiffText`: base → head summary with line totals, changed files with
 * semantic status labels and line counts, expandable inline diffs, Reduce Motion
 * skeletons and an error state with Try Again.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenGitComparisonSheet(
    workspaceId: String,
    baseRef: String,
    headRef: String,
    transport: AidenGitComparisonTransport,
    onDismissRequest: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val fallbackErrorMessage = stringResource(R.string.git_comparison_error_default)
    val fileDiffFallbackErrorMessage = stringResource(R.string.git_comparison_diff_unavailable)
    val controller = remember(
        transport,
        workspaceId,
        baseRef,
        headRef,
        fallbackErrorMessage,
        fileDiffFallbackErrorMessage
    ) {
        AidenGitComparisonController(
            transport = transport,
            workspaceId = workspaceId,
            baseRef = baseRef,
            headRef = headRef,
            fallbackErrorMessage = fallbackErrorMessage,
            fileDiffFallbackErrorMessage = fileDiffFallbackErrorMessage
        )
    }
    val state by controller.state.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    val reduceMotion = aidenReduceMotion()
    val sheetState = rememberAidenFullSheetState()

    val closeSheet: () -> Unit = {
        if (reduceMotion) {
            onDismissRequest()
        } else {
            scope.launch { sheetState.hide() }.invokeOnCompletion {
                if (!sheetState.isVisible) onDismissRequest()
            }
        }
    }

    LaunchedEffect(controller) {
        controller.load()
    }

    val sheetContent: @Composable () -> Unit = {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .fillMaxHeight(0.92f)
                .navigationBarsPadding()
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp, vertical = 12.dp)
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = state.data?.let { stringResource(R.string.git_comparison_base_to_head, it.base, it.head) }
                            ?: stringResource(R.string.git_branch_diff_title),
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold,
                        color = palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.MiddleEllipsis
                    )
                }
                TextButton(
                    onClick = closeSheet,
                    contentPadding = AidenButtonDefaults.TextContentPadding,
                    modifier = Modifier.heightIn(min = 48.dp)
                ) {
                    Text(
                        text = stringResource(R.string.action_done),
                        style = MaterialTheme.typography.labelLarge,
                        color = palette.accentText,
                        fontWeight = FontWeight.Bold
                    )
                }
            }

            val phaseKey = when {
                state.isLoading && state.data == null -> "loading"
                state.data == null -> "error"
                state.data?.files.isNullOrEmpty() -> "empty"
                else -> "files"
            }
            AnimatedContent(
                targetState = phaseKey,
                transitionSpec = {
                    fadeIn(AidenMotion.nonSpatial(reduceMotion)) togetherWith
                        fadeOut(AidenMotion.nonSpatial(reduceMotion))
                },
                label = "git_comparison_phase",
                modifier = Modifier.fillMaxWidth().weight(1f)
            ) { phase ->
                val data = state.data
                when {
                    phase == "loading" -> AidenComparisonSkeleton(
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)
                    )

                    phase == "error" || data == null -> Box(
                        modifier = Modifier.fillMaxSize(),
                        contentAlignment = Alignment.Center
                    ) {
                        AidenEmptyState(
                            icon = Icons.Default.CloudOff,
                            title = stringResource(R.string.git_comparison_unavailable),
                            body = state.errorMessage ?: stringResource(R.string.git_comparison_error_default),
                            action = {
                                AidenTonalButton(
                                    text = stringResource(R.string.action_try_again),
                                    onClick = { scope.launch { controller.retry() } },
                                    modifier = Modifier.heightIn(min = 48.dp)
                                )
                            }
                        )
                    }

                    else -> Column(modifier = Modifier.fillMaxSize()) {
                        val totals = data.totals
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 20.dp, vertical = 4.dp)
                        ) {
                            if (totals != null) {
                                Text(
                                    text = "+${totals.additions}",
                                    style = MaterialTheme.typography.labelLarge,
                                    fontWeight = FontWeight.Bold,
                                    color = palette.successText
                                )
                                Text(
                                    text = "-${totals.deletions}",
                                    style = MaterialTheme.typography.labelLarge,
                                    fontWeight = FontWeight.Bold,
                                    color = palette.dangerText
                                )
                                Spacer(Modifier.width(4.dp))
                            }
                            Text(
                                text = pluralStringResource(
                                    R.plurals.git_compare_summary,
                                    data.files.size,
                                    data.files.size,
                                    data.base,
                                    data.head
                                ),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f)
                            )
                        }

                        if (phase == "empty" || data.files.isEmpty()) {
                            Box(
                                modifier = Modifier.fillMaxWidth().weight(1f),
                                contentAlignment = Alignment.Center
                            ) {
                                AidenEmptyState(
                                    icon = Icons.Default.CheckCircle,
                                    title = stringResource(R.string.git_comparison_no_differences),
                                    body = stringResource(R.string.git_comparison_branches_match)
                                )
                            }
                        } else {
                            val parsedDiffs = remember(data, state.expandedFileIds) {
                                val result = HashMap<String, List<AidenGitDiffLine>>()
                                data.files.forEach { entry ->
                                    val diff = entry.diff
                                    if (entry.file.id in state.expandedFileIds && diff != null) {
                                        result[entry.file.id] = AidenGitDiffLine.parse(diff.diff)
                                    }
                                }
                                result
                            }
                            LazyColumn(
                                modifier = Modifier.fillMaxWidth().weight(1f),
                                contentPadding = PaddingValues(horizontal = 16.dp, vertical = 8.dp)
                            ) {
                                data.files.forEach { entry ->
                                    val fileId = entry.file.id
                                    val expanded = fileId in state.expandedFileIds
                                    item(key = "comparison-file-$fileId") {
                                        AidenComparisonFileRow(
                                            entry = entry,
                                            expanded = expanded,
                                            onToggle = { scope.launch { controller.toggleFile(fileId) } }
                                        )
                                    }
                                    if (expanded) {
                                        val diff = entry.diff
                                        when {
                                            fileId in state.loadingDiffIds -> item(key = "comparison-diff-loading-$fileId") {
                                                AidenComparisonDiffLoading()
                                            }

                                            diff != null -> {
                                                val lines = parsedDiffs[fileId].orEmpty()
                                                if (lines.isEmpty()) {
                                                    item(key = "comparison-diff-empty-$fileId") {
                                                        Text(
                                                            text = stringResource(R.string.git_diff_no_changes),
                                                            style = MaterialTheme.typography.bodySmall,
                                                            color = palette.secondary,
                                                            modifier = Modifier.fillMaxWidth().padding(16.dp)
                                                        )
                                                    }
                                                } else {
                                                    itemsIndexed(
                                                        items = lines,
                                                        key = { index, _ -> "comparison-diff-$fileId-$index" }
                                                    ) { _, line ->
                                                        AidenGitDiffLineRow(line)
                                                    }
                                                }
                                                if (diff.truncated) {
                                                    item(key = "comparison-diff-truncated-$fileId") {
                                                        Text(
                                                            text = stringResource(R.string.git_diff_truncated_phone),
                                                            style = MaterialTheme.typography.bodySmall,
                                                            color = palette.secondary,
                                                            modifier = Modifier.fillMaxWidth().padding(16.dp)
                                                        )
                                                    }
                                                }
                                            }

                                            else -> item(key = "comparison-diff-error-$fileId") {
                                                AidenComparisonDiffError(
                                                    message = state.fileDiffErrors[fileId],
                                                    onRetry = { scope.launch { controller.retryFileDiff(fileId) } }
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (reduceMotion) {
        AidenStillBottomSheet(
            onDismiss = onDismissRequest,
            containerColor = palette.canvas,
            showsDragHandle = false
        ) {
            sheetContent()
        }
    } else {
        ModalBottomSheet(
            onDismissRequest = onDismissRequest,
            sheetState = sheetState,
            containerColor = palette.canvas,
            dragHandle = null,
            sheetGesturesEnabled = AidenUi.ScrollableSheetGesturesEnabled,
            modifier = modifier
        ) {
            sheetContent()
        }
    }
}

/** A changed file row in the comparison sheet: status label, path, counts and an expand chevron. */
@Composable
private fun AidenComparisonFileRow(
    entry: AidenGitComparisonFile,
    expanded: Boolean,
    onToggle: () -> Unit
) {
    val palette = AidenTheme.palette
    val reviewFile = AidenGitReviewFile.from(entry.file)
    val toggleDescription = stringResource(
        if (expanded) R.string.git_comparison_collapse_file else R.string.git_comparison_expand_file,
        entry.file.displayPath
    )
    val stateText = stringResource(
        if (expanded) R.string.git_comparison_expanded else R.string.git_comparison_collapsed
    )
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .padding(vertical = 2.dp)
            .clip(MaterialTheme.shapes.small)
            .background(palette.raised)
            .clickable(
                role = Role.Button,
                onClickLabel = toggleDescription,
                onClick = onToggle
            )
            .semantics { stateDescription = stateText }
            .padding(horizontal = 12.dp, vertical = 10.dp)
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = reviewFile.fileName,
                style = MaterialTheme.typography.bodyMedium,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.MiddleEllipsis
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                Text(
                    text = stringResource(reviewFile.change.titleRes),
                    style = MaterialTheme.typography.bodySmall,
                    color = aidenGitChangeToneColor(reviewFile.change, palette),
                    maxLines = 1
                )
                reviewFile.folder?.let { folder ->
                    Text(
                        text = "· $folder",
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.StartEllipsis
                    )
                }
            }
        }
        if (entry.file.additions != null || entry.file.deletions != null) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                entry.file.additions?.let { additions ->
                    Text(
                        text = "+$additions",
                        style = MaterialTheme.typography.labelSmall,
                        fontWeight = FontWeight.Bold,
                        color = palette.successText
                    )
                }
                entry.file.deletions?.let { deletions ->
                    Text(
                        text = "-$deletions",
                        style = MaterialTheme.typography.labelSmall,
                        fontWeight = FontWeight.Bold,
                        color = palette.dangerText
                    )
                }
            }
        }
        val reduceMotion = aidenReduceMotion()
        val chevronRotation by animateFloatAsState(
            targetValue = if (expanded) 180f else 0f,
            animationSpec = AidenMotion.snappy(reduceMotion),
            label = "comparison_file_chevron"
        )
        Spacer(Modifier.width(8.dp))
        Icon(
            imageVector = Icons.Default.ExpandMore,
            contentDescription = null,
            tint = palette.secondary,
            modifier = Modifier
                .size(18.dp)
                .graphicsLayer { rotationZ = chevronRotation }
        )
    }
}

@Composable
private fun AidenComparisonDiffLoading() {
    val reduceMotion = aidenReduceMotion()
    val palette = AidenTheme.palette
    val loadingDescription = stringResource(R.string.git_comparing_branches)
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(palette.raised)
            .padding(16.dp)
            .clearAndSetSemantics { contentDescription = loadingDescription },
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        AidenSkeletonBlock(Modifier.fillMaxWidth(0.8f), height = 12.dp, animate = !reduceMotion)
        AidenSkeletonBlock(Modifier.fillMaxWidth(0.6f), height = 12.dp, animate = !reduceMotion)
        AidenSkeletonBlock(Modifier.fillMaxWidth(0.72f), height = 12.dp, animate = !reduceMotion)
    }
}

@Composable
private fun AidenComparisonDiffError(message: String?, onRetry: () -> Unit) {
    val palette = AidenTheme.palette
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(palette.raised)
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        Text(
            text = message ?: stringResource(R.string.git_comparison_diff_unavailable),
            style = MaterialTheme.typography.bodySmall,
            color = palette.dangerText
        )
        AidenTonalButton(
            text = stringResource(R.string.action_try_again),
            onClick = onRetry,
            modifier = Modifier.heightIn(min = 48.dp)
        )
    }
}

/** Loading placeholder for the comparison sheet; its shimmer holds still under Reduce Motion. */
@Composable
private fun AidenComparisonSkeleton(modifier: Modifier = Modifier) {
    val reduceMotion = aidenReduceMotion()
    val palette = AidenTheme.palette
    val loadingDescription = stringResource(R.string.git_comparing_branches)
    Column(
        modifier = modifier.clearAndSetSemantics {
            contentDescription = loadingDescription
        },
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        Text(
            text = stringResource(R.string.git_comparing),
            style = MaterialTheme.typography.bodySmall,
            color = palette.secondary
        )
        repeat(3) { index ->
            Surface(
                color = palette.raised,
                shape = MaterialTheme.shapes.small,
                modifier = Modifier.fillMaxWidth()
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.padding(12.dp)
                ) {
                    Column(
                        modifier = Modifier.weight(1f),
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        AidenSkeletonBlock(
                            modifier = Modifier.fillMaxWidth(if (index == 0) 0.55f else 0.62f),
                            height = 14.dp,
                            animate = !reduceMotion
                        )
                        AidenSkeletonBlock(
                            modifier = Modifier.fillMaxWidth(0.38f),
                            height = 12.dp,
                            animate = !reduceMotion
                        )
                    }
                    AidenSkeletonBlock(
                        width = 40.dp,
                        height = 12.dp,
                        animate = !reduceMotion
                    )
                }
            }
        }
    }
}
