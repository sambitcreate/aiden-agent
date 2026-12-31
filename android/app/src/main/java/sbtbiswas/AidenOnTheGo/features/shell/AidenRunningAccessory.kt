package sbtbiswas.AidenOnTheGo.features.shell

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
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
import sbtbiswas.AidenOnTheGo.models.AidenHomeActiveRunItem
import sbtbiswas.AidenOnTheGo.models.AidenHomeMachineSummary
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWorkingIndicator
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

/** What the running accessory shows: the oldest run's title, how many more wait, and its tap target. */
data class AidenRunningSummary(
    val runs: List<AidenHomeActiveRunItem> = emptyList(),
    val primary: AidenHomeActiveRunItem? = null,
    val count: Int = 0,
    val countLabel: String = "",
    val othersCount: Int = 0,
    val title: String? = null,
    val accessibilityLabel: String = ""
) {
    /** Single active run opens directly (matching iOS `AidenRunningSummary.tap`); multiple runs open the sheet. */
    val opensDirectly: Boolean
        get() = count == 1 && primary != null
}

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
 * Sleek full-width running accessory capsule matching iOS `AidenRunningAccessory`:
 * `AidenWorkingIndicator(16dp)` on the left, the single-line oldest run title in the center, and
 * tabular `+N` on the right when additional runs are active.
 *
 * Tapping with a single active run opens that run directly; tapping with multiple runs opens
 * [AidenRunningChatsSheet]. Hidden when nothing runs.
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
    val title = summary.title ?: return
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    var showsSheet by rememberSaveable { mutableStateOf(false) }

    Surface(
        onClick = {
            haptics.selection()
            val single = summary.primary
            if (summary.opensDirectly && single != null) {
                onOpenRun(single)
            } else {
                showsSheet = true
            }
        },
        shape = CircleShape,
        color = palette.raised.copy(alpha = 0.94f),
        contentColor = palette.foreground,
        border = if (focused) {
            BorderStroke(2.dp, palette.focusRing)
        } else {
            BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
        },
        shadowElevation = 1.dp,
        interactionSource = interaction,
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .tactilePress(interaction, targetScale = 0.985f)
            .semantics {
                role = Role.Button
                contentDescription = summary.accessibilityLabel
            }
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clearAndSetSemantics {}
                .padding(horizontal = 16.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            AidenWorkingIndicator(size = 16.dp)
            Text(
                text = title,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.Medium,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f)
            )
            if (summary.othersCount > 0) {
                Text(
                    text = "+${summary.othersCount}",
                    style = MaterialTheme.typography.labelLarge.copy(fontFeatureSettings = "tnum"),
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
            AidenWorkingIndicator(size = 16.dp)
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
