package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenDiffColors
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWorkingIndicator
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion

/**
 * A settled run's work as one line: "Worked 2m 14s · Explored 3 files, …".
 * A tap shows the steps beneath it; the transcript keeps the choice per reply.
 */
@Composable
internal fun AidenRunFoldHeader(
    fold: AidenRunFold,
    expanded: Boolean,
    onToggle: () -> Unit,
    palette: AidenPalette
) {
    val reduceMotion = aidenReduceMotion()
    val chevron by animateFloatAsState(
        targetValue = if (expanded) 180f else 0f,
        animationSpec = AidenMotion.spatial(reduceMotion),
        label = "run_fold_chevron"
    )
    val headline = fold.workedLabel?.let { stringResource(R.string.run_fold_headline, it, fold.summary) } ?: fold.summary
    val failed = if (fold.failureCount > 0) {
        pluralStringResource(R.plurals.run_fold_failed, fold.failureCount, fold.failureCount)
    } else {
        null
    }
    // One element: the headline, what failed, and whether the steps show.
    val label = listOfNotNull(
        headline,
        failed,
        stringResource(if (expanded) R.string.run_fold_expanded else R.string.run_fold_collapsed)
    ).joinToString(", ")
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .heightIn(min = 48.dp)
            .clip(CircleShape)
            .background(palette.foreground.copy(alpha = 0.06f))
            .clickable(role = Role.Button, onClick = onToggle)
            .padding(horizontal = 12.dp, vertical = 6.dp)
            .testTag("aiden.run.fold")
            .clearAndSetSemantics {
                contentDescription = label
                role = Role.Button
            }
    ) {
        Icon(
            Icons.Default.CheckCircle,
            contentDescription = null,
            tint = palette.secondary,
            modifier = Modifier.size(16.dp)
        )
        Text(
            text = headline,
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false)
        )
        if (failed != null) {
            Text(
                text = failed,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.danger
            )
        }
        Icon(
            Icons.Default.ExpandMore,
            contentDescription = null,
            tint = palette.secondary,
            modifier = Modifier.size(18.dp).rotate(chevron)
        )
    }
}

/**
 * What the latest run changed, under its reply: the files with the lines each
 * gained and lost, Review, and Commit when this phone may write Git. Commit
 * never commits by itself; it opens the Git review's commit sheet.
 */
@Composable
internal fun AidenRunChangesCard(
    changes: AidenRunChanges,
    palette: AidenPalette,
    onReview: () -> Unit,
    onCommit: (() -> Unit)?,
    modifier: Modifier = Modifier,
    visibleLimit: Int = 3
) {
    val diff = aidenDiffColors(palette)
    val additions = changes.files.sumOf { it.additions }
    val deletions = changes.files.sumOf { it.deletions }
    val shown = changes.files.take(visibleLimit.coerceAtLeast(0))
    Surface(
        color = palette.sidebar,
        shape = MaterialTheme.shapes.large,
        modifier = modifier.fillMaxWidth().testTag("aiden.run.changes")
    ) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            val title = pluralStringResource(R.plurals.run_changes_title, changes.files.size, changes.files.size)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.semantics(mergeDescendants = true) { heading() }
            ) {
                Icon(Icons.Default.Description, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(18.dp))
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    modifier = Modifier.weight(1f)
                )
                AidenRunLineCounts(additions, deletions, diff.additionInk, diff.deletionInk)
            }
            Column {
                shown.forEach { file ->
                    val name = file.path.substringAfterLast('/')
                    val folder = file.path.substringBeforeLast('/', missingDelimiterValue = "").takeIf { it.isNotEmpty() }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth().heightIn(min = 44.dp).semantics(mergeDescendants = true) {}
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = name,
                                style = MaterialTheme.typography.bodyMedium,
                                color = palette.foreground,
                                maxLines = 1,
                                overflow = TextOverflow.MiddleEllipsis
                            )
                            if (folder != null) {
                                Text(
                                    text = folder,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.secondary,
                                    maxLines = 1,
                                    overflow = TextOverflow.StartEllipsis
                                )
                            }
                        }
                        Spacer(Modifier.size(8.dp))
                        AidenRunLineCounts(file.additions, file.deletions, diff.additionInk, diff.deletionInk)
                    }
                }
                if (changes.files.size > shown.size) {
                    val remaining = changes.files.size - shown.size
                    Text(
                        text = pluralStringResource(R.plurals.run_changes_more, remaining, remaining),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        modifier = Modifier.heightIn(min = 32.dp).padding(top = 6.dp)
                    )
                }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                AidenTonalButton(
                    text = stringResource(R.string.run_changes_review),
                    onClick = onReview,
                    modifier = Modifier.weight(1f).testTag("aiden.run.changes.review")
                )
                if (onCommit != null) {
                    AidenPrimaryButton(
                        text = stringResource(R.string.run_changes_commit),
                        onClick = onCommit,
                        modifier = Modifier.weight(1f).testTag("aiden.run.changes.commit")
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenRunLineCounts(
    additions: Int,
    deletions: Int,
    additionInk: androidx.compose.ui.graphics.Color,
    deletionInk: androidx.compose.ui.graphics.Color
) {
    val description = stringResource(
        R.string.run_changes_lines,
        pluralStringResource(R.plurals.run_changes_lines_added, additions, additions),
        pluralStringResource(R.plurals.run_changes_lines_removed, deletions, deletions)
    )
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier.clearAndSetSemantics { contentDescription = description }
    ) {
        Text("+$additions", style = MaterialTheme.typography.labelMedium, color = additionInk)
        Text("−$deletions", style = MaterialTheme.typography.labelMedium, color = deletionInk)
    }
}

/**
 * The running chat's status line above the composer: the task it is on, how
 * far through the list it is, and Details, which opens the task sheet.
 */
@Composable
fun AidenRunStatusLineRow(
    line: AidenRunStatusLine,
    onDetails: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 4.dp)
            .testTag("aiden.run.statusLine")
    ) {
        AidenWorkingIndicator(color = palette.secondary)
        Text(
            text = stringResource(R.string.run_status_line, line.title, line.completed, line.total),
            style = MaterialTheme.typography.labelMedium,
            color = palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f)
        )
        val detailsDescription = stringResource(R.string.chat_progress_open_tasks_cd)
        Text(
            text = stringResource(R.string.run_status_details),
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
            color = palette.accent,
            modifier = Modifier
                .heightIn(min = 48.dp)
                .clip(CircleShape)
                .clickable(role = Role.Button, onClick = onDetails)
                .padding(horizontal = 8.dp, vertical = 14.dp)
                .semantics { contentDescription = detailsDescription }
        )
    }
}
