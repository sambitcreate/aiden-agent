package sbtbiswas.AidenOnTheGo.features.shell

import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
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
import sbtbiswas.AidenOnTheGo.features.shared.AidenStillBottomSheet
import sbtbiswas.AidenOnTheGo.features.shared.activitymarks.AidenActivityMark
import sbtbiswas.AidenOnTheGo.features.shared.activitymarks.AidenActivityMarkKind
import sbtbiswas.AidenOnTheGo.models.AidenHomeActiveRunItem
import sbtbiswas.AidenOnTheGo.models.AidenHomeMachineSummary
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.util.Locale

/** Localized copy for the running accessory and its sheet; defaults match the iOS wording. */
data class AidenRunningCopy(
    val oneRunning: String = "1 running",
    val manyRunningFormat: String = "%1\$d running",
    val accessibilityOneFormat: String = "Running: %1\$s",
    val accessibilityManyFormat: String = "Running: %1\$s, and %2\$d more",
    val title: String = "Running chats",
    val emptyTitle: String = "Nothing’s running",
    val close: String = "Close"
)

/** What the running accessory shows: the count, the oldest run's title, and how many more wait. */
data class AidenRunningSummary(
    val runs: List<AidenHomeActiveRunItem> = emptyList(),
    val primary: AidenHomeActiveRunItem? = null,
    val count: Int = 0,
    val countLabel: String = "",
    val othersCount: Int = 0,
    val title: String? = null,
    val accessibilityLabel: String = ""
)

/** Runs shown only while their computer is connected, so an offline machine's stale run never shows. */
fun aidenConnectedActiveRuns(
    runs: List<AidenHomeActiveRunItem>,
    machines: List<AidenHomeMachineSummary>
): List<AidenHomeActiveRunItem> {
    if (runs.isEmpty() || machines.isEmpty()) return emptyList()
    val connected = machines.filter { it.isConnected }.map { it.instanceId }.toSet()
    return runs.filter { it.instanceId in connected }
}

/** Aggregates active runs across computers; the oldest run in [runs] is the primary preview. */
fun aidenRunningSummary(
    runs: List<AidenHomeActiveRunItem>,
    copy: AidenRunningCopy = AidenRunningCopy()
): AidenRunningSummary {
    val count = runs.size
    val primary = runs.firstOrNull()
    val title = primary?.let { run -> run.title.ifBlank { run.machineName }.ifBlank { run.statusText } }
    val countLabel = when (count) {
        0 -> ""
        1 -> copy.oneRunning
        else -> format(copy.manyRunningFormat, count)
    }
    val others = (count - 1).coerceAtLeast(0)
    val label = when {
        primary == null -> ""
        others > 0 -> format(copy.accessibilityManyFormat, title.orEmpty(), others)
        else -> format(copy.accessibilityOneFormat, title.orEmpty())
    }
    return AidenRunningSummary(
        runs = runs,
        primary = primary,
        count = count,
        countLabel = countLabel,
        othersCount = others,
        title = title,
        accessibilityLabel = label
    )
}

@Composable
fun rememberAidenRunningCopy(): AidenRunningCopy = AidenRunningCopy(
    oneRunning = stringResource(R.string.running_accessory_one),
    manyRunningFormat = stringResource(R.string.running_accessory_many),
    accessibilityOneFormat = stringResource(R.string.running_accessory_cd_one),
    accessibilityManyFormat = stringResource(R.string.running_accessory_cd_many),
    title = stringResource(R.string.running_chats_title),
    emptyTitle = stringResource(R.string.running_chats_empty),
    close = stringResource(R.string.action_close)
)

/**
 * Compact floating active-runs pill: a live activity mark, "1 running" / "2 running",
 * and the oldest run's title. Tapping opens [AidenRunningChatsSheet] with every active run
 * across paired computers. Hidden when nothing runs.
 */
@Composable
fun AidenRunningAccessory(
    runs: List<AidenHomeActiveRunItem>,
    onOpenRun: (AidenHomeActiveRunItem) -> Unit,
    modifier: Modifier = Modifier
) {
    if (runs.isEmpty()) return
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val copy = rememberAidenRunningCopy()
    val summary = remember(runs, copy) { aidenRunningSummary(runs, copy) }
    val interaction = remember { MutableInteractionSource() }
    var showsSheet by rememberSaveable { mutableStateOf(false) }

    Surface(
        onClick = {
            haptics.selection()
            showsSheet = true
        },
        shape = CircleShape,
        color = palette.raised,
        interactionSource = interaction,
        modifier = modifier
            .heightIn(min = 48.dp)
            .tactilePress(interaction, targetScale = 0.97f)
            .semantics {
                role = Role.Button
                contentDescription = summary.accessibilityLabel
            }
    ) {
        Row(
            modifier = Modifier
                .clearAndSetSemantics {}
                .padding(horizontal = 14.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            AidenActivityMark(
                mark = AidenActivityMarkKind.QUAD_SHUFFLE,
                size = 18.dp,
                active = true,
                color = palette.accent
            )
            Text(
                text = summary.countLabel,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                maxLines = 1
            )
            val title = summary.title
            if (!title.isNullOrBlank()) {
                Box(
                    modifier = Modifier
                        .size(3.dp)
                        .clip(CircleShape)
                        .background(palette.secondary.copy(alpha = 0.6f))
                )
                Text(
                    text = title,
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.widthIn(max = 150.dp)
                )
            }
            if (summary.othersCount > 0) {
                Text(
                    text = "+${summary.othersCount}",
                    style = MaterialTheme.typography.labelMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 1
                )
            }
        }
    }

    if (showsSheet) {
        AidenRunningChatsSheet(
            runs = runs,
            onOpenRun = onOpenRun,
            onDismiss = { showsSheet = false }
        )
    }
}

/** Every active run across paired computers; tapping one opens it and closes the sheet. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenRunningChatsSheet(
    runs: List<AidenHomeActiveRunItem>,
    onOpenRun: (AidenHomeActiveRunItem) -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val body: @Composable () -> Unit = {
        AidenRunningChatsSheetContent(
            runs = runs,
            onOpenRun = onOpenRun,
            onDismiss = onDismiss,
            modifier = modifier
        )
    }
    if (reduceMotion) {
        AidenStillBottomSheet(
            onDismiss = onDismiss,
            containerColor = palette.canvas,
            showsDragHandle = true
        ) { body() }
    } else {
        ModalBottomSheet(
            onDismissRequest = onDismiss,
            sheetState = sheetState,
            containerColor = palette.canvas,
            dragHandle = { BottomSheetDefaults.DragHandle() }
        ) { body() }
    }
}

@Composable
private fun AidenRunningChatsSheetContent(
    runs: List<AidenHomeActiveRunItem>,
    onOpenRun: (AidenHomeActiveRunItem) -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val copy = rememberAidenRunningCopy()
    Column(
        modifier = modifier
            .fillMaxWidth()
            .verticalScroll(rememberScrollState())
            .padding(start = 20.dp, end = 20.dp, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Text(
                text = copy.title,
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                modifier = Modifier
                    .weight(1f)
                    .semantics { heading() }
            )
            AidenShellRoundIconButton(
                icon = Icons.Outlined.Close,
                contentDescription = copy.close,
                onClick = onDismiss,
                containerColor = palette.raised
            )
        }
        if (runs.isEmpty()) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 36.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                Icon(
                    imageVector = Icons.Outlined.CheckCircle,
                    contentDescription = null,
                    tint = palette.secondary,
                    modifier = Modifier.size(28.dp)
                )
                Text(
                    text = copy.emptyTitle,
                    style = MaterialTheme.typography.titleMedium,
                    color = palette.foreground
                )
            }
        } else {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                runs.forEach { run ->
                    AidenRunningChatRow(
                        run = run,
                        onClick = {
                            onDismiss()
                            onOpenRun(run)
                        }
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenRunningChatRow(
    run: AidenHomeActiveRunItem,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val subtitle = listOf(run.machineName, run.statusText)
        .filter { it.isNotBlank() }
        .joinToString(" · ")
    Surface(
        onClick = {
            haptics.selection()
            onClick()
        },
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        interactionSource = interaction,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 60.dp)
            .tactilePress(interaction, targetScale = 0.985f)
            .semantics(mergeDescendants = true) {}
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            AidenActivityMark(
                mark = AidenActivityMarkKind.QUAD_SHUFFLE,
                size = 18.dp,
                active = true,
                color = palette.accent
            )
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                Text(
                    text = run.title,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                if (subtitle.isNotEmpty()) {
                    Text(
                        text = subtitle,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
            Icon(
                imageVector = Icons.AutoMirrored.Filled.KeyboardArrowRight,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(20.dp)
            )
        }
    }
}

private fun format(template: String, vararg args: Any): String =
    String.format(Locale.ROOT, template, *args)
