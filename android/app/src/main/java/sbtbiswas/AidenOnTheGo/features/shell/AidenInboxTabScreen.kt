package sbtbiswas.AidenOnTheGo.features.shell

import android.view.accessibility.AccessibilityManager
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.snap
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.CallSplit
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Laptop
import androidx.compose.material.icons.outlined.Layers
import androidx.compose.material.icons.outlined.MarkEmailRead
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.WifiOff
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxApprovalChoice
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxNotice
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxNoticeText
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCard
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCardState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxQuestionReply
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxSnoozeSheet
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxSwipeAction
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxSwipeState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxTimeText
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenCatchUpEnding
import sbtbiswas.AidenOnTheGo.models.AidenInbox
import sbtbiswas.AidenOnTheGo.models.AidenInboxDuration
import sbtbiswas.AidenOnTheGo.models.AidenInboxSection
import sbtbiswas.AidenOnTheGo.models.AidenInboxSegment
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxEntry
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxHostInput
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxRowState
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxSection
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxSectionKind
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWorkingIndicator
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.time.Duration
import java.time.Instant
import java.time.ZoneId
import java.util.Locale
import kotlin.math.roundToInt
import kotlin.math.sign

private enum class UnifiedRowTone { WARNING, DANGER, WORKING, PLAIN }

private data class UnifiedRowStatus(
    val label: String?,
    val wait: String?,
    val tone: UnifiedRowTone
)

/**
 * The three calm pills shown inside the Unified Inbox capsule selector, matching
 * iOS (`All | Needs you · N | Done`) while preserving every [AidenInboxSegment]
 * value on the store.
 */
enum class AidenInboxDisplayPill {
    ALL,
    NEEDS_YOU,
    DONE
}

/** Maps a store [AidenInboxSegment] onto its 3-pill Inbox selector choice. */
fun aidenInboxDisplayPill(segment: AidenInboxSegment): AidenInboxDisplayPill = when (segment) {
    AidenInboxSegment.NEEDS_YOU -> AidenInboxDisplayPill.NEEDS_YOU
    AidenInboxSegment.DONE -> AidenInboxDisplayPill.DONE
    AidenInboxSegment.RECENT,
    AidenInboxSegment.RUNNING -> AidenInboxDisplayPill.ALL
}

/** Maps a 3-pill Inbox selector choice back to its [AidenInboxSegment]. */
fun aidenInboxSegmentForPill(pill: AidenInboxDisplayPill): AidenInboxSegment = when (pill) {
    AidenInboxDisplayPill.ALL -> AidenInboxSegment.RECENT
    AidenInboxDisplayPill.NEEDS_YOU -> AidenInboxSegment.NEEDS_YOU
    AidenInboxDisplayPill.DONE -> AidenInboxSegment.DONE
}

/** Canonical string label resource for every [AidenInboxSegment]. */
@StringRes
fun aidenInboxSegmentLabelRes(segment: AidenInboxSegment): Int = when (segment) {
    AidenInboxSegment.NEEDS_YOU -> R.string.inbox_section_needs_you
    AidenInboxSegment.RUNNING -> R.string.unified_inbox_segment_running
    AidenInboxSegment.RECENT -> R.string.unified_inbox_segment_recent
    AidenInboxSegment.DONE -> R.string.unified_inbox_segment_done
}

/**
 * Resolves the sections shown for the active 3-pill selection. Under [AidenInboxDisplayPill.ALL]
 * every active section (Needs you, Running when [includeRunningInAll] is true, Pinned, Updates,
 * Earlier) is presented in priority order under the active machine filter, matching iOS's `All`
 * Inbox feed.
 */
fun aidenInboxDisplaySections(
    state: AidenUnifiedInboxState,
    includeRunningInAll: Boolean = true
): List<AidenUnifiedInboxSection> {
    if (aidenInboxDisplayPill(state.segment) != AidenInboxDisplayPill.ALL) {
        return state.sections
    }
    val machineId = state.selectedMachineId
    fun filterMachine(rows: List<AidenUnifiedInboxEntry>): List<AidenUnifiedInboxEntry> =
        if (machineId == null) rows else rows.filter { it.instanceId == machineId }

    val needsYou = filterMachine(state.needsYou)
    val running = filterMachine(state.running)
    val recent = filterMachine(state.recent)
    val pinned = mutableListOf<AidenUnifiedInboxEntry>()
    val updates = mutableListOf<AidenUnifiedInboxEntry>()
    val earlier = mutableListOf<AidenUnifiedInboxEntry>()
    for (entry in recent) {
        when {
            entry.pinned -> pinned += entry
            entry.placement?.section == AidenInboxSection.UPDATES ||
                (!entry.isOnline && entry.rowState == AidenUnifiedInboxRowState.RUNNING) -> updates += entry
            else -> earlier += entry
        }
    }
    return buildList {
        if (needsYou.isNotEmpty()) add(AidenUnifiedInboxSection(AidenUnifiedInboxSectionKind.NEEDS_YOU, needsYou))
        if (includeRunningInAll && running.isNotEmpty()) {
            add(AidenUnifiedInboxSection(AidenUnifiedInboxSectionKind.RUNNING, running))
        }
        if (pinned.isNotEmpty()) add(AidenUnifiedInboxSection(AidenUnifiedInboxSectionKind.PINNED, pinned))
        if (updates.isNotEmpty()) add(AidenUnifiedInboxSection(AidenUnifiedInboxSectionKind.UPDATES, updates))
        if (earlier.isNotEmpty()) add(AidenUnifiedInboxSection(AidenUnifiedInboxSectionKind.EARLIER, earlier))
    }
}

/** Position of one regular Inbox row inside its contiguous card run (matching iOS `AidenListCardPosition`). */
internal enum class AidenInboxCardPosition { ONLY, TOP, MIDDLE, BOTTOM }

/**
 * Computes grouped rounded-corner positions for contiguous non-prompt rows in [rows] so each row
 * can be emitted as its own keyed `LazyColumn` item and animate individually with `animateItem()`.
 */
internal fun aidenInboxCardPositions(
    rows: List<AidenUnifiedInboxEntry>,
    isPromptRow: (AidenUnifiedInboxEntry) -> Boolean
): Map<String, AidenInboxCardPosition> {
    val result = HashMap<String, AidenInboxCardPosition>(rows.size)
    var index = 0
    while (index < rows.size) {
        if (isPromptRow(rows[index])) {
            index += 1
            continue
        }
        val runStart = index
        while (index < rows.size && !isPromptRow(rows[index])) {
            index += 1
        }
        val runSize = index - runStart
        for (offset in 0 until runSize) {
            val row = rows[runStart + offset]
            result[row.key] = when {
                runSize == 1 -> AidenInboxCardPosition.ONLY
                offset == 0 -> AidenInboxCardPosition.TOP
                offset == runSize - 1 -> AidenInboxCardPosition.BOTTOM
                else -> AidenInboxCardPosition.MIDDLE
            }
        }
    }
    return result
}

/** Non-blocked offline hosts visible under [selectedMachineId], deduplicated by `instanceId`. */
internal fun aidenInboxOfflineHosts(
    hosts: List<AidenUnifiedInboxHostInput>,
    selectedMachineId: String?
): List<AidenUnifiedInboxHostInput> {
    val seen = HashSet<String>()
    return hosts.filter { host ->
        !host.isBlocked &&
            !host.isOnline &&
            (selectedMachineId == null || host.instanceId == selectedMachineId) &&
            seen.add(host.instanceId)
    }
}

/**
 * The Unified Inbox across every paired computer: machine filter strip when
 * multiple computers are connected, a calm 3-pill capsule selector
 * (`All | Needs you · N | Done`), a raised Catch Up card, inline approval and
 * question cards, swipe & long-press triage actions with Undo, and individually
 * keyed rows that animate cleanly when cleared.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenInboxTabScreen(
    store: AidenUnifiedInboxStore,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    modifier: Modifier = Modifier,
    contentPadding: PaddingValues = PaddingValues(),
    @Suppress("UNUSED_PARAMETER")
    onOpenMachines: (() -> Unit)? = null,
    onAddComputer: (() -> Unit)? = null,
    onCatchUp: (() -> Unit)? = null,
    onCatchUpFinishedDone: (() -> Unit)? = null,
    onSelectMachine: (String?) -> Unit = {},
    isRefreshing: Boolean = false,
    onRefresh: (() -> Unit)? = null,
    now: Instant = Instant.now(),
    bottomContentPadding: Dp = 0.dp,
    includeRunningInAll: Boolean = true,
    isInitialLoading: Boolean = false,
    onMarkRead: ((AidenUnifiedInboxEntry) -> Unit)? = null,
    onDone: ((AidenUnifiedInboxEntry) -> Unit)? = null,
    onSnooze: ((AidenUnifiedInboxEntry, Instant) -> Unit)? = null,
    onWake: ((AidenUnifiedInboxEntry) -> Unit)? = null,
    onDelete: ((AidenUnifiedInboxEntry) -> Unit)? = null,
    onUndoNotice: ((AidenUnifiedInboxNotice) -> Unit)? = null,
    onReconnectMachine: ((String) -> Unit)? = null
) {
    val state by store.state.collectAsStateWithLifecycle()
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    var snoozeCandidate by remember { mutableStateOf<AidenUnifiedInboxEntry?>(null) }
    var deleteCandidate by remember { mutableStateOf<AidenUnifiedInboxEntry?>(null) }
    val handleMarkRead: (AidenUnifiedInboxEntry) -> Unit = { entry ->
        haptics.selection()
        if (onMarkRead != null) onMarkRead(entry) else store.markRead(entry)
    }
    val handleDone: (AidenUnifiedInboxEntry) -> Unit = { entry ->
        haptics.success()
        if (onDone != null) onDone(entry) else store.toggleDone(entry)
    }
    val handleSnoozePick: (AidenUnifiedInboxEntry, Instant) -> Unit = { entry, until ->
        haptics.selection()
        if (onSnooze != null) onSnooze(entry, until) else store.snooze(entry, until)
    }
    val handleWake: (AidenUnifiedInboxEntry) -> Unit = { entry ->
        haptics.selection()
        if (onWake != null) onWake(entry) else store.wake(entry)
    }
    val handleDelete: (AidenUnifiedInboxEntry) -> Unit = { entry ->
        haptics.warning()
        if (onDelete != null) onDelete(entry) else store.deleteChat(entry)
    }
    val startCatchUp: () -> Unit = {
        haptics.selection()
        if (onCatchUp != null) {
            onCatchUp()
        } else {
            val first = store.startCatchUp()
            if (first != null) onOpenEntry(first)
        }
    }
    val unreachableCatchUpCount = remember(state.needsYou) {
        state.needsYou.count { !it.isOnline }
    }
    Column(
        modifier = modifier
            .fillMaxSize()
            .background(palette.canvas)
            .padding(contentPadding)
            .testTag("unified_inbox_screen")
    ) {
        val ending = state.catchUpEnding
        if (ending != null && state.catchUpQueue == null) {
            AidenCatchUpFinishedScreen(
                ending = ending,
                unreachableCount = unreachableCatchUpCount,
                onDone = {
                    store.dismissCatchUpEnding()
                    onCatchUpFinishedDone?.invoke()
                },
                modifier = Modifier.fillMaxSize()
            )
        } else {
            UnifiedInboxNoticeBannerHost(
                notice = state.notice,
                now = now,
                onUndo = { active ->
                    haptics.selection()
                    if (onUndoNotice != null) {
                        onUndoNotice(active)
                        store.dismissNotice(active.id)
                    } else {
                        store.undoNotice(active)
                    }
                },
                onDismiss = { id -> store.dismissNotice(id) }
            )
            PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = { onRefresh?.invoke() },
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f)
            ) {
                UnifiedInboxFeed(
                    state = state,
                    isLoading = isInitialLoading || state.isLoading,
                    onSelectPill = { pill ->
                        haptics.selection()
                        store.setSegment(aidenInboxSegmentForPill(pill))
                    },
                    onSelectMachine = onSelectMachine,
                    onCatchUp = startCatchUp,
                    onOpenEntry = onOpenEntry,
                    onApprovalChoice = { entry, choice -> store.answerApproval(entry, choice) },
                    onQuestionReply = { entry, reply -> store.answerQuestion(entry, reply) },
                    onMarkRead = handleMarkRead,
                    onDone = handleDone,
                    onRequestSnooze = { entry ->
                        if (entry.offer.wake) handleWake(entry) else snoozeCandidate = entry
                    },
                    onRequestDelete = { entry -> deleteCandidate = entry },
                    onReconnectMachine = onReconnectMachine,
                    onAddComputer = onAddComputer,
                    now = now,
                    bottomContentPadding = bottomContentPadding,
                    includeRunningInAll = includeRunningInAll,
                    modifier = Modifier.fillMaxSize()
                )
            }
        }
    }

    snoozeCandidate?.let { candidate ->
        AidenInboxSnoozeSheet(
            now = now,
            onPick = { until ->
                snoozeCandidate = null
                handleSnoozePick(candidate, until)
            },
            onDismiss = { snoozeCandidate = null }
        )
    }

    deleteCandidate?.let { candidate ->
        AlertDialog(
            onDismissRequest = { deleteCandidate = null },
            shape = AidenShape.Dialog,
            containerColor = palette.raised,
            titleContentColor = palette.foreground,
            textContentColor = palette.secondary,
            title = {
                Text(
                    text = stringResource(R.string.unified_inbox_delete_title),
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.Bold
                )
            },
            text = {
                Text(
                    text = stringResource(R.string.unified_inbox_delete_body),
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary
                )
            },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.unified_inbox_delete_confirm),
                    destructive = true,
                    onClick = {
                        deleteCandidate = null
                        handleDelete(candidate)
                    }
                )
            },
            dismissButton = {
                AidenDialogDismissButton(
                    text = stringResource(R.string.action_cancel),
                    onClick = { deleteCandidate = null }
                )
            },
            modifier = Modifier.testTag("unified_inbox_delete_dialog")
        )
    }
}

@Composable
private fun UnifiedInboxNoticeBannerHost(
    notice: AidenUnifiedInboxNotice?,
    now: Instant,
    onUndo: (AidenUnifiedInboxNotice) -> Unit,
    onDismiss: (java.util.UUID) -> Unit
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val resources = LocalResources.current
    val talkBack = rememberUnifiedInboxTalkBackEnabled()

    LaunchedEffect(notice?.id, talkBack) {
        val active = notice ?: return@LaunchedEffect
        val changed = active.notice as? AidenInboxNotice.Changed ?: return@LaunchedEffect
        if (talkBack) return@LaunchedEffect
        val remainingMs = Duration.between(Instant.now(), changed.staleAt).toMillis().coerceAtLeast(0L)
        if (remainingMs == 0L) {
            onDismiss(active.id)
            return@LaunchedEffect
        }
        delay(remainingMs)
        onDismiss(active.id)
    }

    AnimatedVisibility(
        visible = notice != null,
        enter = if (reduceMotion) {
            fadeIn(snap())
        } else {
            fadeIn(AidenMotion.short(false)) + slideInVertically(AidenMotion.spatial(false)) { -it / 2 }
        },
        exit = if (reduceMotion) {
            fadeOut(snap())
        } else {
            fadeOut(AidenMotion.short(false)) + slideOutVertically(AidenMotion.spatial(false)) { -it / 2 }
        }
    ) {
        val active = notice ?: return@AnimatedVisibility
        val message = remember(active.id, active.notice, now, resources) {
            AidenInboxNoticeText.message(resources, active.notice, now)
        }
        val canUndo = (active.notice as? AidenInboxNotice.Changed)?.undo != null
        Surface(
            color = palette.raised,
            shape = MaterialTheme.shapes.large,
            border = BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f)),
            shadowElevation = 2.dp,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = AidenUi.ScreenGutter, vertical = 6.dp)
                .testTag("unified_inbox_notice_banner")
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 48.dp)
                    .padding(start = 14.dp, end = 6.dp, top = 4.dp, bottom = 4.dp)
            ) {
                Text(
                    text = message,
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.foreground,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier
                        .weight(1f)
                        .semantics { liveRegion = LiveRegionMode.Polite }
                )
                if (canUndo) {
                    TextButton(
                        onClick = { onUndo(active) },
                        modifier = Modifier
                            .heightIn(min = AidenUi.MinimumTouchTarget)
                            .testTag("unified_inbox_notice_undo")
                    ) {
                        Text(
                            text = stringResource(R.string.inbox_action_undo),
                            style = MaterialTheme.typography.labelLarge,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.accentText
                        )
                    }
                }
                IconButton(
                    onClick = { onDismiss(active.id) },
                    modifier = Modifier
                        .size(AidenUi.MinimumTouchTarget)
                        .testTag("unified_inbox_notice_dismiss")
                ) {
                    Icon(
                        imageVector = Icons.Outlined.Close,
                        contentDescription = stringResource(R.string.unified_inbox_notice_dismiss_cd),
                        tint = palette.secondary,
                        modifier = Modifier.size(18.dp)
                    )
                }
            }
        }
    }
}

@Composable
private fun rememberUnifiedInboxTalkBackEnabled(): Boolean {
    val context = LocalContext.current
    val manager = remember(context) { context.getSystemService(AccessibilityManager::class.java) }
    var enabled by remember(manager) { mutableStateOf(manager?.isTouchExplorationEnabled == true) }
    DisposableEffect(manager) {
        val listener = AccessibilityManager.TouchExplorationStateChangeListener { enabled = it }
        manager?.addTouchExplorationStateChangeListener(listener)
        enabled = manager?.isTouchExplorationEnabled == true
        onDispose { manager?.removeTouchExplorationStateChangeListener(listener) }
    }
    return enabled
}

@Composable
private fun UnifiedInboxSegmentControl(
    selected: AidenInboxDisplayPill,
    needsYouCount: Int,
    onSelect: (AidenInboxDisplayPill) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val effectiveFontScale = LocalDensity.current.fontScale * AidenTheme.config.fontSize.scaleFactor
    val stacked = effectiveFontScale >= 1.3f
    Surface(
        shape = RoundedCornerShape(24.dp),
        color = palette.sidebar,
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 6.dp)
    ) {
        if (stacked) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(4.dp)
                    .selectableGroup(),
                verticalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                AidenInboxDisplayPill.entries.forEach { pill ->
                    UnifiedInboxSegmentPill(
                        pill = pill,
                        isSelected = selected == pill,
                        needsYouCount = needsYouCount,
                        stacked = true,
                        reduceMotion = reduceMotion,
                        onSelect = onSelect,
                        modifier = Modifier.fillMaxWidth()
                    )
                }
            }
        } else {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(IntrinsicSize.Min)
                    .padding(4.dp)
                    .selectableGroup(),
                horizontalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                AidenInboxDisplayPill.entries.forEach { pill ->
                    val pillWeight = if (pill == AidenInboxDisplayPill.NEEDS_YOU) 1.5f else 1f
                    UnifiedInboxSegmentPill(
                        pill = pill,
                        isSelected = selected == pill,
                        needsYouCount = needsYouCount,
                        stacked = false,
                        reduceMotion = reduceMotion,
                        onSelect = onSelect,
                        modifier = Modifier
                            .weight(pillWeight)
                            .fillMaxHeight()
                    )
                }
            }
        }
    }
}

@Composable
private fun UnifiedInboxSegmentPill(
    pill: AidenInboxDisplayPill,
    isSelected: Boolean,
    needsYouCount: Int,
    stacked: Boolean,
    reduceMotion: Boolean,
    onSelect: (AidenInboxDisplayPill) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val label = when (pill) {
        AidenInboxDisplayPill.ALL -> stringResource(R.string.chats_segment_all)
        AidenInboxDisplayPill.NEEDS_YOU -> if (needsYouCount > 0) {
            stringResource(R.string.unified_inbox_segment_needs_you_count, needsYouCount)
        } else {
            stringResource(R.string.inbox_section_needs_you)
        }
        AidenInboxDisplayPill.DONE -> stringResource(R.string.unified_inbox_segment_done)
    }
    val fill by animateColorAsState(
        targetValue = if (isSelected) palette.accentFill.fill else Color.Transparent,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "inbox_pill_fill"
    )
    val ink by animateColorAsState(
        targetValue = if (isSelected) palette.accentFill.content else palette.foreground,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "inbox_pill_ink"
    )
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    Surface(
        shape = CircleShape,
        color = fill,
        contentColor = ink,
        border = if (focused) BorderStroke(2.dp, palette.focusRing) else null,
        modifier = modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .testTag("unified_inbox_segment_${pill.name.lowercase()}")
            .tactilePress(interaction, targetScale = 0.97f)
            .clip(CircleShape)
            .selectable(
                selected = isSelected,
                role = Role.Tab,
                interactionSource = interaction,
                indication = ripple(),
                onClick = { if (!isSelected) onSelect(pill) }
            )
            .semantics { this.selected = isSelected }
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 9.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium,
                color = ink,
                textAlign = TextAlign.Center,
                maxLines = if (stacked) 2 else 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun UnifiedInboxCatchUpCard(
    needsYouCount: Int,
    onCatchUp: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val countText = pluralStringResource(
        R.plurals.unified_inbox_catch_up_count,
        needsYouCount,
        needsYouCount
    )
    val description = stringResource(R.string.unified_inbox_catch_up_cd, countText)
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val cardBorder = when {
        focused -> BorderStroke(2.dp, palette.focusRing)
        palette.raised == palette.canvas -> BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
        else -> null
    }
    Surface(
        onClick = onCatchUp,
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        border = cardBorder,
        interactionSource = interaction,
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
            .tactilePress(interaction, targetScale = 0.985f)
            .testTag("unified_inbox_catch_up")
            .clearAndSetSemantics {
                contentDescription = description
                role = Role.Button
                onClick {
                    onCatchUp()
                    true
                }
            }
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 56.dp)
                .padding(horizontal = 16.dp, vertical = 12.dp)
        ) {
            Icon(
                imageVector = Icons.Outlined.Layers,
                contentDescription = null,
                tint = palette.accent,
                modifier = Modifier.size(22.dp)
            )
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                Text(
                    text = stringResource(R.string.unified_inbox_catch_up),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                Text(
                    text = countText,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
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

@Composable
private fun UnifiedInboxFeed(
    state: AidenUnifiedInboxState,
    isLoading: Boolean,
    onSelectPill: (AidenInboxDisplayPill) -> Unit,
    onSelectMachine: (String?) -> Unit,
    onCatchUp: () -> Unit,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    onApprovalChoice: (AidenUnifiedInboxEntry, AidenInboxApprovalChoice) -> Unit,
    onQuestionReply: (AidenUnifiedInboxEntry, AidenInboxQuestionReply) -> Unit,
    onMarkRead: (AidenUnifiedInboxEntry) -> Unit,
    onDone: (AidenUnifiedInboxEntry) -> Unit,
    onRequestSnooze: (AidenUnifiedInboxEntry) -> Unit,
    onRequestDelete: (AidenUnifiedInboxEntry) -> Unit,
    onReconnectMachine: ((String) -> Unit)?,
    onAddComputer: (() -> Unit)?,
    now: Instant,
    bottomContentPadding: Dp,
    includeRunningInAll: Boolean,
    modifier: Modifier = Modifier
) {
    val reduceMotion = aidenReduceMotion()
    val swipeState = remember { AidenInboxSwipeState() }
    val displayPill = aidenInboxDisplayPill(state.segment)
    val displaySections = remember(state, includeRunningInAll) {
        aidenInboxDisplaySections(state, includeRunningInAll = includeRunningInAll)
    }
    val machines = remember(state.hosts) {
        val seen = HashSet<String>()
        val labels = mutableListOf<AidenMachineLabel>()
        for (host in state.hosts) {
            if (host.isBlocked || !seen.add(host.instanceId)) continue
            labels += AidenMachineLabel(
                instanceId = host.instanceId,
                name = host.machineName,
                kind = AidenMachineKind.inferredFromDisplayName(host.machineName),
                finish = AidenMachineFinish.assignmentOrder[
                    Math.floorMod(labels.size, AidenMachineFinish.assignmentOrder.size)
                ]
            )
        }
        labels
    }
    val offlineIds = remember(state.hosts) {
        state.hosts
            .filter { !it.isBlocked && !it.isOnline }
            .mapTo(HashSet()) { it.instanceId }
    }
    val offlineHosts = remember(state.hosts, state.selectedMachineId) {
        aidenInboxOfflineHosts(state.hosts, state.selectedMachineId)
    }
    val machineFilter = state.selectedMachineId
        ?.let(AidenUnifiedMachineFilter::Machine)
        ?: AidenUnifiedMachineFilter.All

    LazyColumn(
        modifier = modifier.aidenReadableWidth(),
        contentPadding = PaddingValues(top = 4.dp, bottom = 32.dp + bottomContentPadding)
    ) {
        if (machines.size > 1) {
            item(key = "unified_inbox_machines") {
                AidenUnifiedMachineStrip(
                    labels = machines,
                    offlineIds = offlineIds,
                    filter = machineFilter,
                    onFilterChange = { next -> onSelectMachine(next.machineId) },
                    modifier = Modifier.padding(top = 2.dp, bottom = 4.dp)
                )
            }
        }
        offlineHosts.forEach { offlineHost ->
            item(key = "unified_inbox_offline_${offlineHost.instanceId}") {
                UnifiedInboxOfflineMachineCard(
                    machineName = offlineHost.machineName,
                    onReconnect = onReconnectMachine?.let { callback -> { callback(offlineHost.instanceId) } },
                    modifier = if (!reduceMotion) Modifier.animateItem() else Modifier
                )
            }
        }
        if (state.hosts.isNotEmpty()) {
            item(key = "unified_inbox_segments") {
                UnifiedInboxSegmentControl(
                    selected = displayPill,
                    needsYouCount = state.needsYouCount,
                    onSelect = onSelectPill
                )
            }
        }
        if (displayPill != AidenInboxDisplayPill.DONE && state.showsCatchUp) {
            item(key = "unified_inbox_catch_up") {
                UnifiedInboxCatchUpCard(
                    needsYouCount = state.needsYouCount,
                    onCatchUp = onCatchUp,
                    modifier = if (!reduceMotion) Modifier.animateItem() else Modifier
                )
            }
        }
        if (displaySections.isEmpty() && isLoading) {
            item(key = "unified_inbox_skeleton") {
                AidenSkeletonList(
                    count = 6,
                    loadingDescription = stringResource(R.string.unified_inbox_loading),
                    modifier = Modifier
                        .padding(top = 8.dp)
                        .testTag("unified_inbox_skeleton")
                )
            }
        } else if (displaySections.isEmpty()) {
            item(key = "unified_inbox_empty") {
                UnifiedInboxEmptyState(
                    state = state,
                    displayPill = displayPill,
                    onAddComputer = onAddComputer
                )
            }
        } else {
            displaySections.forEach { section ->
                item(key = "unified_inbox_header_${section.kind.name}") {
                    UnifiedInboxSectionHeader(
                        kind = section.kind,
                        count = section.entries.size,
                        modifier = if (!reduceMotion) Modifier.animateItem() else Modifier
                    )
                }
                val rows = section.entries
                val cardPositions = aidenInboxCardPositions(rows) { entry ->
                    state.promptFor(entry) != null
                }
                rows.forEach { entry ->
                    val prompt = state.promptFor(entry)
                    if (prompt != null) {
                        item(key = "unified_inbox_prompt_${entry.key}") {
                            UnifiedInboxPromptItem(
                                entry = entry,
                                prompt = prompt,
                                failure = state.promptFailureFor(entry),
                                now = now,
                                onOpenEntry = onOpenEntry,
                                onApprovalChoice = onApprovalChoice,
                                onQuestionReply = onQuestionReply,
                                modifier = if (!reduceMotion) Modifier.animateItem() else Modifier
                            )
                        }
                    } else {
                        val position = cardPositions[entry.key] ?: AidenInboxCardPosition.ONLY
                        item(key = "unified_inbox_row_${section.kind.name}_${entry.key}") {
                            UnifiedInboxRowCardItem(
                                entry = entry,
                                position = position,
                                now = now,
                                swipe = swipeState,
                                onOpenEntry = onOpenEntry,
                                onMarkRead = onMarkRead,
                                onDone = onDone,
                                onRequestSnooze = onRequestSnooze,
                                onRequestDelete = onRequestDelete,
                                modifier = if (!reduceMotion) Modifier.animateItem() else Modifier
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun UnifiedInboxOfflineMachineCard(
    machineName: String,
    onReconnect: (() -> Unit)?,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    Surface(
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        border = if (palette.raised == palette.canvas) {
            BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
        } else {
            null
        },
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
            .testTag("unified_inbox_offline_card_$machineName")
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 10.dp)
        ) {
            Icon(
                imageVector = Icons.Outlined.WifiOff,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(18.dp)
            )
            Text(
                text = stringResource(R.string.unified_inbox_offline_card_body, machineName),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                modifier = Modifier.weight(1f)
            )
            if (onReconnect != null) {
                TextButton(
                    onClick = {
                        haptics.selection()
                        onReconnect()
                    },
                    modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                ) {
                    Text(
                        text = stringResource(R.string.unified_inbox_reconnect),
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.accentText
                    )
                }
            }
        }
    }
}

@Composable
private fun UnifiedInboxEmptyState(
    state: AidenUnifiedInboxState,
    displayPill: AidenInboxDisplayPill,
    onAddComputer: (() -> Unit)?
) {
    val haptics = LocalAidenHaptics.current
    if (state.hosts.isEmpty()) {
        val action: (@Composable () -> Unit)? = onAddComputer?.let { add ->
            {
                AidenPrimaryButton(
                    text = stringResource(R.string.unified_inbox_add_computer),
                    onClick = {
                        haptics.selection()
                        add()
                    }
                )
            }
        }
        AidenEmptyState(
            icon = Icons.Outlined.Devices,
            title = stringResource(R.string.unified_inbox_empty_no_computers_title),
            body = stringResource(R.string.unified_inbox_empty_no_computers_body),
            action = action
        )
        return
    }
    val title: Int
    val body: Int
    when {
        displayPill == AidenInboxDisplayPill.NEEDS_YOU -> {
            title = R.string.unified_inbox_empty_needs_you_title
            body = R.string.unified_inbox_empty_needs_you_body
        }
        displayPill == AidenInboxDisplayPill.DONE -> {
            title = R.string.unified_inbox_empty_done_title
            body = R.string.unified_inbox_empty_done_body
        }
        state.segment == AidenInboxSegment.RUNNING -> {
            title = R.string.unified_inbox_empty_running_title
            body = R.string.unified_inbox_empty_running_body
        }
        else -> {
            title = R.string.unified_inbox_empty_recent_title
            body = R.string.unified_inbox_empty_recent_body
        }
    }
    val icon = if (displayPill == AidenInboxDisplayPill.NEEDS_YOU || displayPill == AidenInboxDisplayPill.DONE) {
        Icons.Outlined.CheckCircle
    } else {
        Icons.Outlined.Layers
    }
    AidenEmptyState(
        icon = icon,
        title = stringResource(title),
        body = stringResource(body)
    )
}

@Composable
private fun UnifiedInboxSectionHeader(
    kind: AidenUnifiedInboxSectionKind,
    count: Int,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val titleRes = when (kind) {
        AidenUnifiedInboxSectionKind.NEEDS_YOU -> R.string.inbox_section_needs_you
        AidenUnifiedInboxSectionKind.PINNED -> R.string.inbox_section_pinned
        AidenUnifiedInboxSectionKind.UPDATES -> R.string.inbox_section_updates
        AidenUnifiedInboxSectionKind.EARLIER -> R.string.inbox_section_earlier
        AidenUnifiedInboxSectionKind.RUNNING -> R.string.unified_inbox_segment_running
        AidenUnifiedInboxSectionKind.DONE -> R.string.unified_inbox_section_done
    }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = modifier
            .fillMaxWidth()
            .padding(start = AidenUi.ScreenGutter + 4.dp, end = AidenUi.ScreenGutter, top = 16.dp, bottom = 6.dp)
            .semantics(mergeDescendants = true) { heading() }
    ) {
        if (kind == AidenUnifiedInboxSectionKind.RUNNING) {
            AidenWorkingIndicator(size = 10.dp)
        }
        Text(
            text = stringResource(titleRes),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.Medium,
            color = palette.secondary
        )
        Text(
            text = count.toString(),
            style = MaterialTheme.typography.labelMedium,
            color = palette.secondary
        )
    }
}

private val UnifiedSwipeActionWidth = 84.dp

private fun unifiedInboxCardShape(position: AidenInboxCardPosition): Shape {
    val outer = AidenShape.GroupOuter
    return when (position) {
        AidenInboxCardPosition.ONLY -> RoundedCornerShape(outer)
        AidenInboxCardPosition.TOP -> RoundedCornerShape(topStart = outer, topEnd = outer, bottomStart = 0.dp, bottomEnd = 0.dp)
        AidenInboxCardPosition.MIDDLE -> RoundedCornerShape(0.dp)
        AidenInboxCardPosition.BOTTOM -> RoundedCornerShape(topStart = 0.dp, topEnd = 0.dp, bottomStart = outer, bottomEnd = outer)
    }
}

@Composable
private fun UnifiedInboxRowCardItem(
    entry: AidenUnifiedInboxEntry,
    position: AidenInboxCardPosition,
    now: Instant,
    swipe: AidenInboxSwipeState,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    onMarkRead: (AidenUnifiedInboxEntry) -> Unit,
    onDone: (AidenUnifiedInboxEntry) -> Unit,
    onRequestSnooze: (AidenUnifiedInboxEntry) -> Unit,
    onRequestDelete: (AidenUnifiedInboxEntry) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val shape = unifiedInboxCardShape(position)
    val topPadding = if (position == AidenInboxCardPosition.ONLY || position == AidenInboxCardPosition.TOP) 4.dp else 0.dp
    val bottomPadding = if (position == AidenInboxCardPosition.ONLY || position == AidenInboxCardPosition.BOTTOM) 4.dp else 0.dp
    val showTopDivider = position == AidenInboxCardPosition.MIDDLE || position == AidenInboxCardPosition.BOTTOM

    val markReadLabel = stringResource(R.string.inbox_action_mark_read)
    val doneLabel = stringResource(if (entry.offer.undone) R.string.inbox_action_undone else R.string.inbox_action_done)
    val snoozeLabel = stringResource(if (entry.offer.wake) R.string.inbox_action_wake else R.string.inbox_action_snooze)
    val deleteLabel = stringResource(R.string.unified_inbox_action_delete)

    val leading = if (entry.isBot) {
        emptyList()
    } else {
        buildList {
            if (entry.offer.markRead) {
                add(
                    AidenInboxSwipeAction(
                        label = markReadLabel,
                        icon = Icons.Outlined.MarkEmailRead,
                        tint = palette.accent,
                        ink = palette.accentText,
                        testTag = "unified_inbox_mark_read_${entry.key}",
                        onClick = { onMarkRead(entry) }
                    )
                )
            }
        }
    }
    val trailing = if (entry.isBot) {
        emptyList()
    } else {
        buildList {
            if (entry.offer.done || entry.offer.undone) {
                add(
                    AidenInboxSwipeAction(
                        label = doneLabel,
                        icon = Icons.Outlined.CheckCircle,
                        tint = palette.success,
                        ink = palette.successText,
                        testTag = "unified_inbox_done_${entry.key}",
                        onClick = { onDone(entry) }
                    )
                )
            }
            if (entry.offer.snooze || entry.offer.wake) {
                add(
                    AidenInboxSwipeAction(
                        label = snoozeLabel,
                        icon = Icons.Outlined.Schedule,
                        tint = palette.warning,
                        ink = palette.warningText,
                        testTag = "unified_inbox_snooze_${entry.key}",
                        onClick = { onRequestSnooze(entry) }
                    )
                )
            }
        }
    }
    val accessibilityActions = if (entry.isBot) {
        emptyList()
    } else {
        buildList {
            (leading + trailing).forEach { action ->
                add(CustomAccessibilityAction(action.label) { action.onClick(); true })
            }
            if (entry.isOnline) {
                add(CustomAccessibilityAction(deleteLabel) { onRequestDelete(entry); true })
            }
        }
    }

    var menuExpanded by remember(entry.key) { mutableStateOf(false) }

    Surface(
        color = palette.raised,
        shape = shape,
        border = if (palette.raised == palette.canvas) {
            BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
        } else {
            null
        },
        modifier = modifier
            .fillMaxWidth()
            .padding(start = AidenUi.ScreenGutter, end = AidenUi.ScreenGutter, top = topPadding, bottom = bottomPadding)
            .clip(shape)
            .testTag("unified_inbox_row_${entry.key}")
    ) {
        Column(Modifier.fillMaxWidth()) {
            if (showTopDivider) {
                HorizontalDivider(
                    color = MaterialTheme.colorScheme.outlineVariant,
                    modifier = Modifier.padding(start = 42.dp, end = 12.dp)
                )
            }
            Box(Modifier.fillMaxWidth()) {
                UnifiedInboxSwipeContainer(
                    key = entry.key,
                    swipe = swipe,
                    leading = leading,
                    trailing = trailing,
                    surfaceColor = palette.raised
                ) {
                    UnifiedInboxRow(
                        entry = entry,
                        now = now,
                        onOpenEntry = onOpenEntry,
                        onLongClick = if (entry.isBot) null else { { menuExpanded = true } },
                        accessibilityActions = accessibilityActions
                    )
                }
                if (!entry.isBot) {
                    DropdownMenu(
                        expanded = menuExpanded,
                        onDismissRequest = { menuExpanded = false },
                        containerColor = palette.raised
                    ) {
                        if (entry.offer.markRead) {
                            DropdownMenuItem(
                                text = { Text(markReadLabel, color = palette.foreground) },
                                leadingIcon = {
                                    Icon(Icons.Outlined.MarkEmailRead, contentDescription = null, tint = palette.foreground)
                                },
                                onClick = {
                                    menuExpanded = false
                                    onMarkRead(entry)
                                },
                                modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                            )
                        }
                        if (entry.offer.done || entry.offer.undone) {
                            DropdownMenuItem(
                                text = { Text(doneLabel, color = palette.foreground) },
                                leadingIcon = {
                                    Icon(Icons.Outlined.CheckCircle, contentDescription = null, tint = palette.foreground)
                                },
                                onClick = {
                                    menuExpanded = false
                                    onDone(entry)
                                },
                                modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                            )
                        }
                        if (entry.offer.snooze || entry.offer.wake) {
                            DropdownMenuItem(
                                text = { Text(snoozeLabel, color = palette.foreground) },
                                leadingIcon = {
                                    Icon(Icons.Outlined.Schedule, contentDescription = null, tint = palette.foreground)
                                },
                                onClick = {
                                    menuExpanded = false
                                    onRequestSnooze(entry)
                                },
                                modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                            )
                        }
                        DropdownMenuItem(
                            text = {
                                Text(
                                    text = deleteLabel,
                                    color = if (entry.isOnline) palette.dangerText else palette.secondary
                                )
                            },
                            leadingIcon = {
                                Icon(
                                    Icons.Outlined.DeleteOutline,
                                    contentDescription = null,
                                    tint = if (entry.isOnline) palette.dangerText else palette.secondary
                                )
                            },
                            enabled = entry.isOnline,
                            onClick = {
                                menuExpanded = false
                                onRequestDelete(entry)
                            },
                            modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun UnifiedInboxSwipeContainer(
    key: String,
    swipe: AidenInboxSwipeState,
    leading: List<AidenInboxSwipeAction>,
    trailing: List<AidenInboxSwipeAction>,
    surfaceColor: Color,
    content: @Composable () -> Unit
) {
    val density = LocalDensity.current
    val direction = if (LocalLayoutDirection.current == LayoutDirection.Rtl) -1f else 1f
    val leadingPx = with(density) { (UnifiedSwipeActionWidth * leading.size).toPx() }
    val trailingPx = with(density) { (UnifiedSwipeActionWidth * trailing.size).toPx() }
    val offset = remember(key) { Animatable(0f) }
    val scope = rememberCoroutineScope()
    val reduceMotion = aidenReduceMotion()

    fun settle(target: Float) {
        if (target != 0f) swipe.openKey = key
        else if (swipe.openKey == key) swipe.openKey = null
        scope.launch { offset.animateTo(target, AidenMotion.spatial(reduceMotion)) }
    }

    LaunchedEffect(swipe.openKey) {
        if (swipe.openKey != key && offset.value != 0f) {
            offset.animateTo(0f, AidenMotion.spatial(reduceMotion))
        }
    }
    LaunchedEffect(leadingPx, trailingPx) {
        if (offset.value > leadingPx || offset.value < -trailingPx) {
            offset.snapTo(0f)
            if (swipe.openKey == key) swipe.openKey = null
        }
    }

    val dragState = rememberDraggableState { delta ->
        scope.launch {
            offset.snapTo((offset.value + delta * direction).coerceIn(-trailingPx, leadingPx))
        }
    }
    val shown by remember { derivedStateOf { sign(offset.value) } }

    Box(Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
        if (shown > 0f) {
            Row(Modifier.fillMaxHeight().fillMaxWidth(), horizontalArrangement = Arrangement.Start) {
                leading.forEach { action ->
                    UnifiedInboxSwipeActionButton(action) {
                        settle(0f)
                        action.onClick()
                    }
                }
            }
        } else if (shown < 0f) {
            Row(Modifier.fillMaxHeight().fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                trailing.forEach { action ->
                    UnifiedInboxSwipeActionButton(action) {
                        settle(0f)
                        action.onClick()
                    }
                }
            }
        }
        Box(
            Modifier
                .offset { IntOffset((offset.value * direction).roundToInt(), 0) }
                .draggable(
                    state = dragState,
                    orientation = Orientation.Horizontal,
                    enabled = leading.isNotEmpty() || trailing.isNotEmpty(),
                    onDragStarted = { swipe.openKey = key },
                    onDragStopped = { velocity ->
                        val logicalVelocity = velocity * direction
                        val value = offset.value
                        val target = when {
                            value > 0f && (value > leadingPx / 2 || logicalVelocity > 1200f) -> leadingPx
                            value < 0f && (value < -trailingPx / 2 || logicalVelocity < -1200f) -> -trailingPx
                            else -> 0f
                        }
                        settle(target)
                    }
                )
                .background(surfaceColor)
        ) {
            content()
        }
    }
}

@Composable
private fun UnifiedInboxSwipeActionButton(action: AidenInboxSwipeAction, onClick: () -> Unit) {
    val ink = action.ink
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
        modifier = Modifier
            .width(UnifiedSwipeActionWidth)
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .fillMaxHeight()
            .background(action.tint.copy(alpha = 0.14f))
            .clickable(onClickLabel = action.label, role = Role.Button, onClick = onClick)
            .testTag(action.testTag)
    ) {
        Icon(action.icon, contentDescription = null, tint = ink, modifier = Modifier.size(20.dp))
        Spacer(Modifier.height(2.dp))
        Text(
            text = action.label,
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.SemiBold,
            color = ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
    }
}

@Composable
private fun UnifiedInboxPromptItem(
    entry: AidenUnifiedInboxEntry,
    prompt: AidenInboxPromptCardState,
    failure: String?,
    now: Instant,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    onApprovalChoice: (AidenUnifiedInboxEntry, AidenInboxApprovalChoice) -> Unit,
    onQuestionReply: (AidenUnifiedInboxEntry, AidenInboxQuestionReply) -> Unit,
    modifier: Modifier = Modifier
) {
    val chat = entry.chatSummary ?: return
    val title = entry.title.ifBlank { stringResource(R.string.workspace_new_chat) }
    val since = chat.attentionSince ?: chat.lastAssistantAt ?: chat.updatedAt
    Column(
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 6.dp)
            .testTag("unified_inbox_prompt_${entry.key}")
    ) {
        if (entry.showsMachineBadge) {
            AidenMachineAttributionPill(
                machineName = entry.machineName,
                modifier = Modifier.padding(start = 4.dp, bottom = 6.dp)
            )
        }
        AidenInboxPromptCard(
            title = title,
            since = since,
            now = now,
            state = prompt,
            onOpen = { onOpenEntry(entry) },
            onApprovalChoice = { choice -> onApprovalChoice(entry, choice) },
            onQuestionReply = { reply -> onQuestionReply(entry, reply) },
            failure = failure,
            modifier = Modifier.fillMaxWidth()
        )
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun UnifiedInboxRow(
    entry: AidenUnifiedInboxEntry,
    now: Instant,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    onLongClick: (() -> Unit)? = null,
    accessibilityActions: List<CustomAccessibilityAction> = emptyList()
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val title = if (entry.isBot) {
        entry.title
    } else {
        entry.title.ifBlank { stringResource(R.string.workspace_new_chat) }
    }
    val botReason = if (entry.isBot) botReasonText(entry.botSummary) else null
    val status = unifiedRowStatus(entry = entry, now = now, botReason = botReason)
    val offlineLabel = stringResource(R.string.unified_inbox_offline)
    val unreadLabel = stringResource(R.string.inbox_status_unread)
    val openLabel = stringResource(R.string.inbox_action_open)
    val machine = entry.showsMachineBadge
    val detail = if (entry.isBot) {
        null
    } else {
        listOfNotNull(
            entry.workspaceName?.takeIf { it.isNotBlank() },
            offlineLabel.takeIf { !entry.isOnline }
        ).joinToString(" · ").takeIf { it.isNotEmpty() }
    }
    val accessibilityName = buildList {
        add(if (entry.isBot) stringResource(R.string.unified_inbox_bot_cd, title) else title)
        if (machine) add(entry.machineName)
        if (entry.isBot) botReason?.let { add(it) } else detail?.let { add(it) }
        status.label?.let { add(it) }
        status.wait?.let { add(it) }
        if (entry.unread) add(unreadLabel)
    }.joinToString(", ")
    val open = {
        haptics.selection()
        onOpenEntry(entry)
    }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .combinedClickable(
                role = Role.Button,
                onClick = open,
                onLongClick = onLongClick?.let { trigger ->
                    {
                        haptics.selection()
                        trigger()
                    }
                }
            )
            .clearAndSetSemantics {
                contentDescription = accessibilityName
                role = Role.Button
                onClick(label = openLabel) {
                    open()
                    true
                }
                if (accessibilityActions.isNotEmpty()) {
                    customActions = accessibilityActions
                }
            }
            .padding(horizontal = 12.dp, vertical = 8.dp)
    ) {
        Box(
            modifier = Modifier.width(28.dp),
            contentAlignment = Alignment.CenterStart
        ) {
            when {
                entry.isBot -> {
                    val initial = entry.title.trim().firstOrNull()?.uppercaseChar()?.toString() ?: "?"
                    Box(
                        modifier = Modifier
                            .size(24.dp)
                            .background(palette.accent.copy(alpha = 0.14f), CircleShape),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(
                            text = initial,
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.Bold,
                            color = palette.accentText
                        )
                    }
                }
                entry.rowState == AidenUnifiedInboxRowState.RUNNING && entry.isOnline -> {
                    AidenWorkingIndicator(size = 14.dp, color = palette.accent)
                }
                entry.unread -> {
                    Box(
                        Modifier
                            .size(9.dp)
                            .background(if (entry.isOnline) palette.accent else palette.secondary, CircleShape)
                    )
                }
                else -> {
                    Box(
                        Modifier
                            .size(9.dp)
                            .border(1.5.dp, palette.secondary.copy(alpha = 0.55f), CircleShape)
                    )
                }
            }
        }
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp)
            ) {
                if (entry.chatSummary?.forkedFrom != null) {
                    Icon(
                        Icons.AutoMirrored.Filled.CallSplit,
                        contentDescription = null,
                        tint = palette.secondary,
                        modifier = Modifier.size(13.dp)
                    )
                }
                Text(
                    text = title,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = if (entry.unread) FontWeight.SemiBold else FontWeight.Medium,
                    color = if (entry.isOnline) palette.foreground else palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            if (machine || detail != null) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    if (machine) {
                        AidenMachineAttributionPill(machineName = entry.machineName)
                    }
                    if (detail != null) {
                        Text(
                            text = detail,
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }
            }
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier.padding(start = 8.dp)
        ) {
            if (entry.rowState == AidenUnifiedInboxRowState.RUNNING && entry.isOnline && entry.isBot) {
                AidenWorkingIndicator(size = 12.dp, color = palette.secondary)
            }
            status.label?.let { label ->
                when (status.tone) {
                    UnifiedRowTone.WARNING, UnifiedRowTone.DANGER -> {
                        val fill = if (status.tone == UnifiedRowTone.DANGER) palette.danger else palette.warning
                        val ink = if (status.tone == UnifiedRowTone.DANGER) palette.dangerText else palette.warningText
                        Text(
                            text = label,
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = ink,
                            maxLines = 1,
                            modifier = Modifier
                                .background(fill.copy(alpha = 0.12f), RoundedCornerShape(50))
                                .padding(horizontal = 7.dp, vertical = 2.dp)
                        )
                    }
                    UnifiedRowTone.WORKING, UnifiedRowTone.PLAIN -> {
                        Text(
                            text = label,
                            style = MaterialTheme.typography.labelMedium,
                            color = palette.secondary,
                            maxLines = 1
                        )
                    }
                }
            }
            status.wait?.let { wait ->
                Text(
                    text = wait,
                    style = MaterialTheme.typography.labelMedium,
                    color = palette.secondary,
                    maxLines = 1
                )
            }
        }
    }
}

@Composable
private fun AidenMachineAttributionPill(
    machineName: String,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Surface(
        shape = RoundedCornerShape(50),
        color = palette.secondary.copy(alpha = 0.14f),
        contentColor = palette.foreground,
        modifier = modifier
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp)
        ) {
            Icon(
                Icons.Outlined.Laptop,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(12.dp)
            )
            Text(
                text = machineName,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.Medium,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun botReasonText(bot: AidenBotSummary?): String? {
    if (bot == null) return null
    val issues = bot.issueCount ?: 0
    if (issues > 0) {
        return pluralStringResource(R.plurals.unified_inbox_bot_issues, issues, issues)
    }
    if (bot.needsYou) return stringResource(R.string.bot_activity_waiting)
    return when (bot.sessionState) {
        AidenBotSessionState.INTERRUPTED -> stringResource(R.string.chat_agent_state_interrupted)
        AidenBotSessionState.NEEDS_MODEL -> stringResource(R.string.bot_session_needs_model)
        AidenBotSessionState.RUNNING -> stringResource(R.string.bots_status_working)
        else -> null
    }
}

@Composable
private fun unifiedRowStatus(
    entry: AidenUnifiedInboxEntry,
    now: Instant,
    botReason: String?
): UnifiedRowStatus {
    if (entry.isBot) {
        val reason = botReason ?: entry.subtitle.takeIf { it.isNotBlank() }
        val tone = when (entry.rowState) {
            AidenUnifiedInboxRowState.NEEDS_INPUT, AidenUnifiedInboxRowState.NEEDS_APPROVAL -> UnifiedRowTone.WARNING
            AidenUnifiedInboxRowState.RUNNING -> UnifiedRowTone.WORKING
            else -> UnifiedRowTone.PLAIN
        }
        return UnifiedRowStatus(label = reason, wait = null, tone = tone)
    }
    val chat = entry.chatSummary ?: return UnifiedRowStatus(label = null, wait = null, tone = UnifiedRowTone.PLAIN)
    if (!entry.isOnline && entry.rowState == AidenUnifiedInboxRowState.RUNNING) {
        return UnifiedRowStatus(
            label = stringResource(R.string.unified_inbox_last_seen_running),
            wait = null,
            tone = UnifiedRowTone.PLAIN
        )
    }
    val waitingSince = chat.attentionSince ?: chat.lastAssistantAt ?: chat.updatedAt
    return when (entry.rowState) {
        AidenUnifiedInboxRowState.NEEDS_APPROVAL -> UnifiedRowStatus(
            label = stringResource(R.string.inbox_status_approval),
            wait = AidenInboxDuration.text(waitingSince, now),
            tone = UnifiedRowTone.WARNING
        )
        AidenUnifiedInboxRowState.NEEDS_INPUT -> UnifiedRowStatus(
            label = stringResource(R.string.inbox_status_question),
            wait = AidenInboxDuration.text(waitingSince, now),
            tone = UnifiedRowTone.WARNING
        )
        AidenUnifiedInboxRowState.FAILED -> UnifiedRowStatus(
            label = stringResource(R.string.inbox_status_failed),
            wait = AidenInboxDuration.text(waitingSince, now),
            tone = UnifiedRowTone.DANGER
        )
        AidenUnifiedInboxRowState.RUNNING -> {
            val label = chat.runStartedAt?.let {
                stringResource(R.string.inbox_status_working_for, AidenInboxDuration.text(it, now))
            } ?: stringResource(R.string.inbox_status_working)
            UnifiedRowStatus(label = label, wait = null, tone = UnifiedRowTone.WORKING)
        }
        AidenUnifiedInboxRowState.READY, AidenUnifiedInboxRowState.IDLE -> {
            val doneHeld = entry.doneAt != null &&
                AidenInbox.holdsDone(AidenInbox.Signals.of(chat, isOpen = false))
            if (doneHeld) {
                return UnifiedRowStatus(
                    label = stringResource(R.string.inbox_status_done),
                    wait = null,
                    tone = UnifiedRowTone.PLAIN
                )
            }
            val snoozedUntil = entry.snoozedUntil?.takeIf { it.isAfter(now) }
            if (snoozedUntil != null) {
                val time = AidenInboxTimeText.weekdayTime(snoozedUntil, ZoneId.systemDefault(), Locale.getDefault())
                return UnifiedRowStatus(
                    label = stringResource(R.string.inbox_status_until, time),
                    wait = null,
                    tone = UnifiedRowTone.PLAIN
                )
            }
            val since = if (entry.rowState == AidenUnifiedInboxRowState.READY) {
                chat.lastAssistantAt ?: chat.updatedAt
            } else {
                chat.updatedAt
            }
            UnifiedRowStatus(
                label = null,
                wait = AidenInboxDuration.text(since, now),
                tone = UnifiedRowTone.PLAIN
            )
        }
    }
}

/**
 * Calm end of a Catch Up run: All caught up after the last row, or a note that
 * unvisited rows are still waiting when the run was left early. When
 * [unreachableCount] > 0, also notes chats waiting on offline computers.
 */
@Composable
fun AidenCatchUpFinishedScreen(
    ending: AidenCatchUpEnding,
    onDone: () -> Unit,
    modifier: Modifier = Modifier,
    unreachableCount: Int = 0
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val caughtUp = ending == AidenCatchUpEnding.ALL_CAUGHT_UP
    val title = stringResource(
        if (caughtUp) R.string.unified_inbox_catchup_finished_all_title
        else R.string.unified_inbox_catchup_finished_left_title
    )
    val body = stringResource(
        if (caughtUp) R.string.unified_inbox_catchup_finished_all_body
        else R.string.unified_inbox_catchup_finished_left_body
    )
    val safeUnreachable = unreachableCount.coerceAtLeast(0)
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
        modifier = modifier
            .fillMaxSize()
            .background(palette.canvas)
            .aidenReadableWidth()
            .padding(horizontal = AidenUi.ScreenGutter)
            .testTag("unified_inbox_catchup_finished")
    ) {
        Box(
            modifier = Modifier
                .size(72.dp)
                .background(palette.raised, CircleShape),
            contentAlignment = Alignment.Center
        ) {
            Icon(
                imageVector = if (caughtUp) Icons.Outlined.CheckCircle else Icons.Outlined.Layers,
                contentDescription = null,
                tint = if (caughtUp) palette.successText else palette.secondary,
                modifier = Modifier.size(32.dp)
            )
        }
        Spacer(Modifier.height(20.dp))
        Text(
            text = title,
            style = MaterialTheme.typography.headlineSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.foreground,
            textAlign = TextAlign.Center
        )
        Spacer(Modifier.height(8.dp))
        Text(
            text = body,
            style = MaterialTheme.typography.bodyMedium,
            color = palette.secondary,
            textAlign = TextAlign.Center
        )
        if (safeUnreachable > 0) {
            Spacer(Modifier.height(8.dp))
            Text(
                text = pluralStringResource(
                    R.plurals.unified_inbox_catchup_unreachable,
                    safeUnreachable,
                    safeUnreachable
                ),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                textAlign = TextAlign.Center,
                modifier = Modifier.testTag("unified_inbox_catchup_unreachable")
            )
        }
        Spacer(Modifier.height(24.dp))
        AidenPrimaryButton(
            text = stringResource(R.string.unified_inbox_catchup_finished_done),
            onClick = {
                haptics.selection()
                onDone()
            },
            modifier = Modifier.testTag("unified_inbox_catchup_finished_done")
        )
    }
}

/**
 * The Catch Up "Next" action shared by Chat and Bot Chat top bars. Attachments
 * in the composer are not carried to the next chat, so moving asks first.
 */
@Composable
fun AidenCatchUpNextToolbarButton(
    onNext: (() -> Unit)?,
    holdsAttachments: Boolean,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    remainingCount: Int? = null
) {
    if (onNext == null) return
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    var confirming by remember { mutableStateOf(false) }
    val label = when {
        remainingCount == null -> stringResource(R.string.unified_inbox_next)
        remainingCount > 1 -> stringResource(R.string.inbox_catch_up_next_count, remainingCount)
        else -> stringResource(R.string.inbox_catch_up_done_button)
    }
    val description = when {
        remainingCount == null -> {
            val hint = stringResource(R.string.unified_inbox_next_hint)
            "$label, $hint"
        }
        remainingCount > 1 -> pluralStringResource(
            R.plurals.inbox_catch_up_next_count_cd,
            remainingCount,
            remainingCount
        )
        else -> label
    }
    val performNext = {
        if (enabled) {
            haptics.selection()
            if (holdsAttachments) confirming = true else onNext()
        }
    }
    Surface(
        onClick = performNext,
        enabled = enabled,
        shape = RoundedCornerShape(50),
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = palette.foreground,
        modifier = modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .testTag("unified_inbox_next")
            .clearAndSetSemantics {
                contentDescription = description
                role = Role.Button
                onClick {
                    performNext()
                    enabled
                }
            }
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                maxLines = 1
            )
        }
    }
    if (confirming) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            shape = AidenShape.Dialog,
            containerColor = palette.raised,
            titleContentColor = palette.foreground,
            textContentColor = palette.secondary,
            title = {
                Text(
                    text = stringResource(R.string.unified_inbox_discard_title),
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.Bold
                )
            },
            text = {
                Text(
                    text = stringResource(R.string.unified_inbox_discard_message),
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary
                )
            },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.unified_inbox_discard_confirm),
                    destructive = true,
                    onClick = {
                        confirming = false
                        haptics.warning()
                        onNext()
                    }
                )
            },
            dismissButton = {
                AidenDialogDismissButton(
                    text = stringResource(R.string.unified_inbox_discard_stay),
                    onClick = { confirming = false }
                )
            },
            modifier = Modifier.testTag("unified_inbox_discard_dialog")
        )
    }
}

