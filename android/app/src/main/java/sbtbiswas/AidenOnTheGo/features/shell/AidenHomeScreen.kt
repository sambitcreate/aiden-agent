package sbtbiswas.AidenOnTheGo.features.shell

import android.view.accessibility.AccessibilityManager
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.GraphicEq
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.Mic
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.WifiOff
import androidx.compose.material.icons.rounded.ArrowUpward
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import kotlinx.coroutines.delay
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotCanonicalAvatarView
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIconGlyph
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenHomeActiveRunItem
import sbtbiswas.AidenOnTheGo.models.AidenHomeBotDigestItem
import sbtbiswas.AidenOnTheGo.models.AidenHomeBotEntry
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigest
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigestBuilder
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigestCopy
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigestStatus
import sbtbiswas.AidenOnTheGo.models.AidenHomeFeedEntry
import sbtbiswas.AidenOnTheGo.models.AidenHomeMachineSummary
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAmbientBackdrop
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.time.Instant

/** One chat in Home's compact Recent list under the Bots digest. */
data class AidenHomeRecentChat(
    val instanceId: String,
    val chatId: String,
    val title: String,
    val subtitle: String,
    val workspaceName: String? = null,
    val machineName: String? = null,
    val updatedAt: Instant? = null,
    val needsYou: Boolean = false,
    val isRunning: Boolean = false
)

internal const val AIDEN_HOME_RECENT_CHAT_LIMIT = 5
internal val AIDEN_HOME_SPRITE_MIN_WIDTH: Dp = 64.dp
internal val AIDEN_HOME_SPRITE_MAX_WIDTH: Dp = 88.dp

/** The newest few recent chats Home renders below its Bots digest. */
internal fun aidenHomeRecentChatDisplayRows(
    chats: List<AidenHomeRecentChat>
): List<AidenHomeRecentChat> = chats.take(AIDEN_HOME_RECENT_CHAT_LIMIT)

/** Headline + optional preview snippet extracted from a digest item's combined summary. */
internal data class AidenHomeDigestDisplayLines(
    val headline: String,
    val preview: String
)

/** Splits `"Headline · Preview"` cleanly so digest rows mirror iOS's 2-line hierarchy. */
internal fun aidenHomeDigestDisplayLines(summaryText: String): AidenHomeDigestDisplayLines {
    val separator = " · "
    val splitIndex = summaryText.indexOf(separator)
    return if (splitIndex >= 0) {
        AidenHomeDigestDisplayLines(
            headline = summaryText.substring(0, splitIndex).trim(),
            preview = summaryText.substring(splitIndex + separator.length).trim()
        )
    } else {
        AidenHomeDigestDisplayLines(
            headline = summaryText.trim(),
            preview = ""
        )
    }
}

/** Pure 24-hour news cutoff for Home's Bot digest, matching iOS `AidenHomeDigest.newsWindow`. */
internal fun aidenHomeDigestCutoff(now: Instant): Instant = now.minusSeconds(86_400L)

/** What the "From your Bots" digest renders when it has no rows, matching iOS `AidenHomeFeedState`. */
internal enum class AidenHomeDigestEmptyMode { LOADING, OFFLINE, NO_BOTS, PARTIAL, QUIET }

internal fun aidenHomeDigestEmptyMode(
    hasBots: Boolean,
    isLoading: Boolean,
    machines: List<AidenHomeMachineSummary>
): AidenHomeDigestEmptyMode = when {
    isLoading -> AidenHomeDigestEmptyMode.LOADING
    machines.isNotEmpty() && machines.none { it.isConnected } -> AidenHomeDigestEmptyMode.OFFLINE
    !hasBots -> AidenHomeDigestEmptyMode.NO_BOTS
    machines.any { !it.isConnected } && machines.any { it.isConnected } -> AidenHomeDigestEmptyMode.PARTIAL
    else -> AidenHomeDigestEmptyMode.QUIET
}

/** Pure cycling timing and index progression for Home's composer placeholder prompts. */
internal object AidenHomePlaceholderCycle {
    const val HOLD_DURATION_MILLIS = 3_600L
    const val FADE_OUT_DURATION_MILLIS = 350
    const val FADE_IN_DURATION_MILLIS = 400
    const val RESTORE_DURATION_MILLIS = 220

    fun shouldCycle(
        promptCount: Int,
        isFocused: Boolean,
        text: String,
        reduceMotion: Boolean,
        isResumed: Boolean = true,
        isTalkBackEnabled: Boolean = false
    ): Boolean =
        promptCount > 1 &&
            !isFocused &&
            text.isEmpty() &&
            !reduceMotion &&
            isResumed &&
            !isTalkBackEnabled

    fun nextIndex(currentIndex: Int, promptCount: Int): Int {
        if (promptCount <= 0) return 0
        val normalized = ((currentIndex % promptCount) + promptCount) % promptCount
        return (normalized + 1) % promptCount
    }

    fun promptAt(prompts: List<String>, index: Int, fallback: String = ""): String {
        if (prompts.isEmpty()) return fallback
        val normalized = ((index % prompts.size) + prompts.size) % prompts.size
        return prompts[normalized]
    }
}

/** Primary circular action button state inside Home's single-line quick composer. */
internal enum class AidenHomePrimaryActionMode { SEND, LIVE_VOICE, DISABLED_SEND }

internal fun aidenHomePrimaryActionMode(
    text: String,
    canSend: Boolean,
    liveVoiceAvailable: Boolean,
    hasLiveVoiceHandler: Boolean
): AidenHomePrimaryActionMode = when {
    text.isNotBlank() && canSend -> AidenHomePrimaryActionMode.SEND
    text.isBlank() && liveVoiceAvailable && hasLiveVoiceHandler -> AidenHomePrimaryActionMode.LIVE_VOICE
    else -> AidenHomePrimaryActionMode.DISABLED_SEND
}

/** "See all" routes to Catch Up when items wait on the user, matching iOS `seeAllFromHome`. */
internal fun aidenHomeSeeAllRoutesToCatchUp(needsYouTotal: Int): Boolean = needsYouTotal > 0

/** Shows "See all" only when the digest capped rows or items wait on the user. */
internal fun aidenHomeShowsSeeAll(hasMore: Boolean, needsYouTotal: Int): Boolean =
    hasMore || needsYouTotal > 0

/** TalkBack label for a Home Bot sprite, matching iOS `AidenHomeView` sprite accessibility. */
internal fun aidenHomeSpriteContentDescription(
    bot: AidenBotSummary,
    online: Boolean,
    offlineLabel: String,
    copy: AidenHomeDigestCopy = AidenHomeDigestCopy()
): String {
    val status = if (online) {
        AidenHomeDigestBuilder.attentionReason(bot, copy)
    } else {
        offlineLabel
    }
    return if (status.isNullOrBlank()) bot.name else "${bot.name}, $status"
}

/** Everything the v3 Home screen renders. Built by the shell from the session, Bots and active runs. */
data class AidenHomeScreenState(
    val machines: List<AidenHomeMachineSummary> = emptyList(),
    val bots: List<AidenHomeBotEntry> = emptyList(),
    val feed: List<AidenHomeFeedEntry> = emptyList(),
    val activeRuns: List<AidenHomeActiveRunItem> = emptyList(),
    val selectedMachineId: String? = null,
    val name: String? = null,
    val greetingName: String = "",
    val lastVisit: Instant? = null,
    val now: Instant = Instant.now(),
    /** Chats waiting on an approval or question, counted for Inbox and See-all routing. */
    val waitingChats: Int = 0,
    /** Optional authoritative count for the Inbox shortcut badge; defaults to Bots + chats waiting. */
    val inboxNeedsYouCount: Int? = null,
    val composerText: String = "",
    val composerNotice: String? = null,
    val isSending: Boolean = false,
    val isLoadingBots: Boolean = false,
    val hiddenMachineIds: Set<String> = emptySet(),
    /** Whether rows carry their computer's name: only when more than one computer is paired. */
    val showsMachineBadges: Boolean = machines.size > 1,
    /** Recent chats shown under the Bots digest, newest first; Home caps the list at five. */
    val recentChats: List<AidenHomeRecentChat> = emptyList()
)

/** User actions Home raises; the shell owns navigation, persistence, and chat creation. */
data class AidenHomeActions(
    val onOpenDrawer: () -> Unit = {},
    val onOpenSettings: () -> Unit = {},
    val onOpenSearch: () -> Unit = {},
    val onOpenInbox: () -> Unit = {},
    val onAddComputer: () -> Unit = {},
    val onManageComputers: () -> Unit = {},
    val onSelectMachine: (String) -> Unit = {},
    val onOpenBot: (AidenHomeBotDigestItem) -> Unit = {},
    val onOpenBotSprite: (AidenHomeBotEntry) -> Unit = {},
    val onSeeAllBots: () -> Unit = {},
    val onCatchUp: () -> Unit = {},
    val onOpenBots: () -> Unit = {},
    val onComposerTextChange: (String) -> Unit = {},
    val onSend: (String, String?) -> Unit = { _, _ -> },
    val onVoiceInput: () -> Unit = {},
    val onOpenActiveRun: (AidenHomeActiveRunItem) -> Unit = {},
    val onOpenChat: (instanceId: String, chatId: String) -> Unit = { _, _ -> }
)

/** The localized digest copy from `strings_home_v3.xml`. */
@Composable
fun rememberAidenHomeDigestCopy(): AidenHomeDigestCopy = AidenHomeDigestCopy(
    goodMorning = stringResource(R.string.home_greeting_morning),
    goodAfternoon = stringResource(R.string.home_greeting_afternoon),
    goodEvening = stringResource(R.string.home_greeting_evening),
    hello = stringResource(R.string.home_greeting_hello),
    greetingWithNameFormat = stringResource(R.string.home_greeting_with_name),
    unpairedSubtitle = stringResource(R.string.home_status_unpaired),
    allQuiet = stringResource(R.string.home_status_all_quiet),
    connectedOne = stringResource(R.string.home_status_connected_one),
    connectedManyFormat = stringResource(R.string.home_status_connected_many),
    needsYouOne = stringResource(R.string.home_status_needs_you_one),
    needsYouManyFormat = stringResource(R.string.home_status_needs_you_many),
    chatNeedsYouOne = stringResource(R.string.home_status_chat_needs_you_one),
    chatNeedsYouManyFormat = stringResource(R.string.home_status_chat_needs_you_many),
    needsYouOneThing = stringResource(R.string.home_reason_one_thing),
    needsYouManyThingsFormat = stringResource(R.string.home_reason_many_things),
    waitingForYou = stringResource(R.string.home_reason_waiting_for_you),
    interrupted = stringResource(R.string.home_reason_interrupted),
    needsModel = stringResource(R.string.home_reason_needs_model),
    working = stringResource(R.string.home_status_working),
    needsYou = stringResource(R.string.home_status_needs_you),
    failed = stringResource(R.string.home_status_failed),
    update = "",
    justNow = stringResource(R.string.bots_age_just_now),
    minutesAgoFormat = stringResource(R.string.bots_age_minutes),
    hoursAgoFormat = stringResource(R.string.bots_age_hours),
    daysAgoFormat = stringResource(R.string.bots_age_days),
    starterAsk = stringResource(R.string.home_starter_ask),
    starterBuild = stringResource(R.string.home_starter_build),
    starterPlan = stringResource(R.string.home_starter_plan),
    starterStartTask = stringResource(R.string.home_starter_task)
)

/**
 * The calm v3 Home screen, matching iOS `AidenHomeView` and `AidenChatsTabView`:
 * the clean greeting, Bot sprites, flat hairline "From your Bots" digest, grouped
 * Recent chats card, progressive bottom fade, and single-line cycling quick composer.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenHomeScreen(
    state: AidenHomeScreenState,
    modifier: Modifier = Modifier,
    actions: AidenHomeActions = AidenHomeActions(),
    coordinator: AidenRemoteCoordinator? = null,
    showTopBar: Boolean = true,
    applyBottomSystemInsets: Boolean = true,
    showBottomRunsAccessory: Boolean = true,
    liveVoiceAvailable: Boolean = false,
    onStartLiveVoice: (() -> Unit)? = null,
    onComposerFocusedChange: ((Boolean) -> Unit)? = null,
    bottomExtraClearance: Dp = 0.dp,
    isRefreshing: Boolean = false,
    onRefresh: (() -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val fontScale = AidenTheme.config.fontSize.scaleFactor
    val density = LocalDensity.current
    val copy = rememberAidenHomeDigestCopy()
    val runOnCopy = rememberAidenRunOnCopy()
    val haptics = LocalAidenHaptics.current

    val visibleBots = remember(state.bots, state.hiddenMachineIds) {
        state.bots.filter { it.instanceId !in state.hiddenMachineIds }
    }
    val digestCutoff = remember(state.now) { aidenHomeDigestCutoff(state.now) }
    val digest = remember(visibleBots, state.feed, state.machines, state.now, digestCutoff, copy) {
        AidenHomeDigestBuilder.buildDigest(
            bots = visibleBots,
            feed = state.feed,
            machines = state.machines,
            now = state.now,
            since = digestCutoff,
            copy = copy
        )
    }
    val effectiveGreetingName = state.greetingName.takeIf { it.isNotBlank() } ?: state.name
    val greeting = remember(state.now, effectiveGreetingName, copy) {
        AidenHomeDigestBuilder.greeting(state.now, effectiveGreetingName, copy = copy)
    }
    val needsYouBots = digest.needsYouCount
    val needsYouTotal = state.inboxNeedsYouCount ?: (needsYouBots + state.waitingChats)
    val starterSuggestions = remember(copy) { AidenHomeDigestBuilder.starterSuggestions(copy) }
    val sprites = remember(visibleBots) { AidenHomeDigestBuilder.sprites(visibleBots) }
    val workedWhileAway = digest.hasNewSince(state.lastVisit)

    var showsRunOnSheet by rememberSaveable { mutableStateOf(false) }
    var pickedMachineId by rememberSaveable { mutableStateOf<String?>(null) }
    val defaultMachineId = remember(state.machines, state.selectedMachineId) {
        AidenRunOnResolver.defaultSelection(state.machines, state.selectedMachineId)
    }
    val selectedMachineId = pickedMachineId
        ?.takeIf { id -> state.machines.any { it.instanceId == id && !it.isRevoked } }
        ?: defaultMachineId
    val selectedMachine = state.machines.firstOrNull { it.instanceId == selectedMachineId }
    val activityByMachine = remember(state.activeRuns) {
        state.activeRuns.groupBy { it.instanceId }.mapValues { (_, runs) ->
            AidenRunOnActivity(
                runningBots = runs.count { it.isBot },
                runningChats = runs.count { !it.isBot }
            )
        }
    }
    val runOnComputers = remember(state.machines, selectedMachineId, activityByMachine, state.now, runOnCopy) {
        AidenRunOnResolver.computers(
            machines = state.machines,
            selectedId = selectedMachineId,
            activity = activityByMachine,
            now = state.now,
            copy = runOnCopy
        )
    }
    val connectedRuns = remember(state.activeRuns, state.machines) {
        aidenConnectedActiveRuns(state.activeRuns, state.machines)
    }
    val latestOnComposerFocusedChange by rememberUpdatedState(onComposerFocusedChange)
    var isComposerFocused by remember { mutableStateOf(false) }
    DisposableEffect(Unit) {
        onDispose { latestOnComposerFocusedChange?.invoke(false) }
    }

    var bottomOverlayHeightPx by remember { mutableIntStateOf(0) }
    val bottomOverlayClearance = if (bottomOverlayHeightPx > 0) {
        with(density) { bottomOverlayHeightPx.toDp() } + 24.dp
    } else {
        112.dp + bottomExtraClearance
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(palette.canvas)
    ) {
        AidenAmbientBackdrop(Modifier.matchParentSize())
        if (state.machines.isEmpty()) {
            Column(Modifier.fillMaxSize()) {
                AidenHomeUnpairedTopBar(
                    onOpenDrawer = actions.onOpenDrawer,
                    onOpenSettings = actions.onOpenSettings
                )
                AidenHomeUnpairedContent(
                    onAddComputer = {
                        haptics.impactLight()
                        actions.onAddComputer()
                    },
                    applySystemInsets = applyBottomSystemInsets,
                    bottomExtraClearance = bottomExtraClearance,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f)
                )
            }
        } else {
            Column(Modifier.fillMaxSize()) {
                if (showTopBar) {
                    val pillLabel = if (state.machines.size == 1) {
                        state.machines.first().name
                    } else {
                        pluralStringResource(
                            R.plurals.home_run_on_many,
                            state.machines.size,
                            state.machines.size
                        )
                    }
                    AidenHomePairedTopBar(
                        pillLabel = pillLabel,
                        hasOnline = state.machines.any { it.isConnected },
                        needsYouCount = needsYouTotal,
                        onOpenDrawer = actions.onOpenDrawer,
                        onOpenRunOn = {
                            haptics.selection()
                            showsRunOnSheet = true
                        },
                        onOpenSearch = actions.onOpenSearch,
                        onOpenInbox = actions.onOpenInbox
                    )
                }
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth()
                ) {
                    PullToRefreshBox(
                        isRefreshing = isRefreshing,
                        onRefresh = { onRefresh?.invoke() },
                        modifier = Modifier.fillMaxSize()
                    ) {
                        Column(
                            modifier = Modifier
                                .fillMaxSize()
                                .aidenReadableWidth()
                                .verticalScroll(rememberScrollState())
                        ) {
                            Column(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(
                                        start = AidenUi.ScreenGutter,
                                        end = AidenUi.ScreenGutter,
                                        top = 12.dp
                                    ),
                                verticalArrangement = Arrangement.spacedBy(24.dp)
                            ) {
                                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                    Text(
                                        text = greeting,
                                        style = MaterialTheme.typography.headlineLarge.copy(
                                            fontSize = (34f * fontScale).sp,
                                            lineHeight = (40f * fontScale).sp,
                                            fontWeight = FontWeight.Bold,
                                            letterSpacing = (-0.5).sp
                                        ),
                                        color = palette.foreground,
                                        modifier = Modifier.semantics { heading() }
                                    )
                                    if (workedWhileAway) {
                                        Text(
                                            text = stringResource(R.string.home_away_working),
                                            style = MaterialTheme.typography.bodyMedium,
                                            color = palette.secondary
                                        )
                                    }
                                }
                                when {
                                    sprites.isNotEmpty() -> Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                                        AidenHomeSpriteRow(
                                            entries = sprites,
                                            machines = state.machines,
                                            copy = copy,
                                            coordinator = coordinator,
                                            onOpen = actions.onOpenBotSprite
                                        )
                                        if (state.machines.none { it.isConnected }) {
                                            AidenHomeOfflineBotsNote(text = stringResource(R.string.home_offline_bots))
                                        }
                                    }
                                    state.isLoadingBots -> AidenHomeSpriteSkeletonRow()
                                    state.machines.none { it.isConnected } ->
                                        AidenHomeOfflineBotsNote(text = stringResource(R.string.home_bots_offline_empty))
                                }
                                AidenHomeDigestSection(
                                    digest = digest,
                                    hasBots = visibleBots.isNotEmpty(),
                                    machines = state.machines,
                                    showsSeeAll = aidenHomeShowsSeeAll(digest.hasMore, needsYouTotal),
                                    isLoading = state.isLoadingBots,
                                    coordinator = coordinator,
                                    onOpenBot = actions.onOpenBot,
                                    onSeeAll = {
                                        if (aidenHomeSeeAllRoutesToCatchUp(needsYouTotal)) {
                                            actions.onCatchUp()
                                        } else {
                                            actions.onSeeAllBots()
                                        }
                                    },
                                    onOpenBots = actions.onOpenBots
                                )
                                if (state.recentChats.isNotEmpty()) {
                                    AidenHomeRecentChatsSection(
                                        chats = state.recentChats,
                                        showMachine = state.showsMachineBadges,
                                        onOpenChat = actions.onOpenChat
                                    )
                                }
                            }
                            Spacer(Modifier.height(bottomOverlayClearance))
                        }
                    }

                    AidenHomeBottomArea(
                        connectedRuns = connectedRuns,
                        showRunsAccessory = showBottomRunsAccessory,
                        composerText = state.composerText,
                        onComposerTextChange = actions.onComposerTextChange,
                        starterSuggestions = starterSuggestions,
                        selectedMachine = selectedMachine,
                        isFocused = isComposerFocused,
                        onFocusedChange = { focused ->
                            if (isComposerFocused != focused) {
                                isComposerFocused = focused
                                latestOnComposerFocusedChange?.invoke(focused)
                            }
                        },
                        onOpenRunOn = { showsRunOnSheet = true },
                        onVoiceInput = {
                            haptics.selection()
                            actions.onVoiceInput()
                        },
                        liveVoiceAvailable = liveVoiceAvailable,
                        onStartLiveVoice = onStartLiveVoice,
                        onSend = actions.onSend,
                        onOpenActiveRun = actions.onOpenActiveRun,
                        notice = state.composerNotice,
                        isSending = state.isSending,
                        applySystemInsets = applyBottomSystemInsets,
                        bottomExtraClearance = bottomExtraClearance,
                        modifier = Modifier
                            .align(Alignment.BottomCenter)
                            .onSizeChanged { bottomOverlayHeightPx = it.height }
                    )
                }
            }
        }
    }

    if (showsRunOnSheet) {
        AidenRunOnSheet(
            computers = runOnComputers,
            onSelect = { computer ->
                pickedMachineId = computer.id
                actions.onSelectMachine(computer.id)
                showsRunOnSheet = false
            },
            onAddComputer = {
                showsRunOnSheet = false
                actions.onAddComputer()
            },
            onManageComputers = {
                showsRunOnSheet = false
                actions.onManageComputers()
            },
            onDismiss = { showsRunOnSheet = false }
        )
    }
}

@Composable
internal fun AidenShellRoundIconButton(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    containerColor: Color = AidenTheme.palette.raised,
    contentColor: Color = AidenTheme.palette.foreground,
    enabled: Boolean = true
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val iconTint = if (enabled) contentColor else contentColor.copy(alpha = 0.38f)
    Surface(
        onClick = {
            haptics.selection()
            onClick()
        },
        enabled = enabled,
        shape = CircleShape,
        color = containerColor,
        contentColor = iconTint,
        border = if (focused) {
            BorderStroke(2.dp, palette.focusRing)
        } else {
            BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
        },
        interactionSource = interaction,
        modifier = modifier
            .size(48.dp)
            .tactilePress(interaction, targetScale = 0.92f)
            .semantics {
                role = Role.Button
                this.contentDescription = contentDescription
            }
    ) {
        Box(contentAlignment = Alignment.Center) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = iconTint,
                modifier = Modifier.size(22.dp)
            )
        }
    }
}

@Composable
private fun AidenHomeUnpairedTopBar(
    onOpenDrawer: () -> Unit,
    onOpenSettings: () -> Unit
) {
    val palette = AidenTheme.palette
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .height(64.dp)
            .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        AidenShellRoundIconButton(
            icon = Icons.Default.Menu,
            contentDescription = stringResource(R.string.home_open_menu),
            onClick = onOpenDrawer
        )
        Spacer(Modifier.weight(1f))
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Image(
                painter = painterResource(R.drawable.aiden_app_icon),
                contentDescription = null,
                contentScale = ContentScale.Fit,
                modifier = Modifier.size(28.dp)
            )
            Text(
                text = stringResource(R.string.home_app_mark),
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground
            )
        }
        Spacer(Modifier.weight(1f))
        AidenShellRoundIconButton(
            icon = Icons.Outlined.Settings,
            contentDescription = stringResource(R.string.settings_title),
            onClick = onOpenSettings
        )
    }
}

@Composable
private fun AidenHomeUnpairedContent(
    onAddComputer: () -> Unit,
    applySystemInsets: Boolean,
    bottomExtraClearance: Dp,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    BoxWithConstraints(
        modifier = modifier
            .then(if (applySystemInsets) Modifier.navigationBarsPadding() else Modifier)
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .heightIn(min = maxHeight)
                .padding(
                    start = 32.dp,
                    end = 32.dp,
                    top = 24.dp,
                    bottom = 24.dp + bottomExtraClearance
                ),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterVertically)
        ) {
            AidenMachineIcon(
                kind = AidenMachineKind.MACBOOK,
                finish = AidenMachineFinish.BLUE,
                size = 112.dp
            )
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Text(
                    text = stringResource(R.string.home_unpaired_title),
                    style = MaterialTheme.typography.headlineSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    textAlign = TextAlign.Center
                )
                Text(
                    text = stringResource(R.string.home_unpaired_body),
                    style = MaterialTheme.typography.bodyLarge,
                    color = palette.secondary,
                    textAlign = TextAlign.Center
                )
            }
            AidenHomeSolidPill(
                label = stringResource(R.string.home_add_computer),
                onClick = onAddComputer,
                leadingIcon = Icons.Outlined.Add,
                modifier = Modifier.padding(top = 4.dp)
            )
        }
    }
}

@Composable
private fun AidenHomePairedTopBar(
    pillLabel: String,
    hasOnline: Boolean,
    needsYouCount: Int,
    onOpenDrawer: () -> Unit,
    onOpenRunOn: () -> Unit,
    onOpenSearch: () -> Unit,
    onOpenInbox: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val pillDescription = stringResource(R.string.home_run_on_pill_cd, pillLabel)
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .height(64.dp)
            .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        AidenShellRoundIconButton(
            icon = Icons.Default.Menu,
            contentDescription = stringResource(R.string.home_open_menu),
            onClick = onOpenDrawer
        )
        Box(
            modifier = Modifier.weight(1f),
            contentAlignment = Alignment.Center
        ) {
            val interaction = remember { MutableInteractionSource() }
            val focused by interaction.collectIsFocusedAsState()
            Surface(
                onClick = {
                    haptics.selection()
                    onOpenRunOn()
                },
                shape = CircleShape,
                color = palette.raised,
                border = if (focused) {
                    BorderStroke(2.dp, palette.focusRing)
                } else {
                    BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
                },
                interactionSource = interaction,
                modifier = Modifier
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .tactilePress(interaction, targetScale = 0.97f)
                    .semantics {
                        role = Role.Button
                        contentDescription = pillDescription
                    }
            ) {
                Row(
                    modifier = Modifier
                        .clearAndSetSemantics {}
                        .padding(horizontal = 14.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .size(8.dp)
                            .clip(CircleShape)
                            .background(if (hasOnline) palette.success else palette.secondary.copy(alpha = 0.5f))
                    )
                    Text(
                        text = pillLabel,
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.widthIn(max = 180.dp)
                    )
                    Icon(
                        imageVector = Icons.Default.KeyboardArrowDown,
                        contentDescription = null,
                        tint = palette.secondary,
                        modifier = Modifier.size(16.dp)
                    )
                }
            }
        }
        AidenShellRoundIconButton(
            icon = Icons.Outlined.Search,
            contentDescription = stringResource(R.string.action_search),
            onClick = onOpenSearch
        )
        AidenInboxShortcut(
            needsYouCount = needsYouCount,
            onClick = onOpenInbox
        )
    }
}

@Composable
private fun AidenInboxShortcut(
    needsYouCount: Int,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val label = if (needsYouCount > 0) {
        stringResource(R.string.home_inbox_needs_you_cd, needsYouCount)
    } else {
        stringResource(R.string.inbox_title)
    }
    val badgeText = if (needsYouCount > 99) {
        stringResource(R.string.home_inbox_badge_overflow)
    } else {
        stringResource(R.string.home_inbox_badge_count, needsYouCount)
    }
    Box(Modifier.size(48.dp)) {
        Surface(
            onClick = {
                haptics.selection()
                onClick()
            },
            shape = CircleShape,
            color = palette.raised,
            border = if (focused) {
                BorderStroke(2.dp, palette.focusRing)
            } else {
                BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
            },
            interactionSource = interaction,
            modifier = Modifier
                .size(48.dp)
                .tactilePress(interaction, targetScale = 0.92f)
                .semantics {
                    role = Role.Button
                    contentDescription = label
                }
        ) {
            Box(contentAlignment = Alignment.Center) {
                AidenNavIconGlyph(
                    icon = AidenNavIcon.INBOX,
                    selected = false,
                    tint = palette.foreground,
                    modifier = Modifier.size(22.dp)
                )
            }
        }
        if (needsYouCount > 0) {
            Surface(
                shape = CircleShape,
                color = palette.dangerFill.fill,
                contentColor = palette.dangerFill.content,
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .offset(x = 2.dp, y = (-2).dp)
                    .heightIn(min = 18.dp)
                    .clearAndSetSemantics {}
            ) {
                Text(
                    text = badgeText,
                    style = MaterialTheme.typography.labelSmall,
                    fontWeight = FontWeight.Bold,
                    color = palette.dangerFill.content,
                    maxLines = 1,
                    modifier = Modifier.padding(horizontal = 5.dp, vertical = 1.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenHomeSpriteRow(
    entries: List<AidenHomeBotEntry>,
    machines: List<AidenHomeMachineSummary>,
    copy: AidenHomeDigestCopy,
    coordinator: AidenRemoteCoordinator?,
    onOpen: (AidenHomeBotEntry) -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val offlineLabel = stringResource(R.string.run_on_power_offline)
    val onlineById = remember(machines) {
        machines.associate { it.instanceId to it.isConnected }
    }
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(20.dp),
        verticalAlignment = Alignment.Top
    ) {
        entries.forEach { entry ->
            val online = onlineById[entry.instanceId] ?: false
            val interaction = remember(entry.instanceId, entry.bot.id) { MutableInteractionSource() }
            val focused by interaction.collectIsFocusedAsState()
            val description = aidenHomeSpriteContentDescription(
                bot = entry.bot,
                online = online,
                offlineLabel = offlineLabel,
                copy = copy
            )
            Column(
                modifier = Modifier
                    .widthIn(min = AIDEN_HOME_SPRITE_MIN_WIDTH, max = AIDEN_HOME_SPRITE_MAX_WIDTH)
                    .clip(MaterialTheme.shapes.medium)
                    .then(
                        if (focused) {
                            Modifier.border(2.dp, palette.focusRing, MaterialTheme.shapes.medium)
                        } else {
                            Modifier
                        }
                    )
                    .clickable(
                        role = Role.Button,
                        interactionSource = interaction,
                        indication = ripple()
                    ) {
                        haptics.selection()
                        onOpen(entry)
                    }
                    .tactilePress(interaction, targetScale = 0.95f)
                    .semantics {
                        role = Role.Button
                        contentDescription = description
                    }
                    .padding(vertical = 4.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Box(
                    modifier = Modifier
                        .size(56.dp)
                        .alpha(if (online) 1f else 0.5f)
                ) {
                    AidenBotCanonicalAvatarView(
                        avatar = entry.bot.avatar,
                        botId = entry.bot.id,
                        coordinator = coordinator,
                        name = entry.bot.name,
                        size = 56.dp,
                        working = online && AidenHomeDigestBuilder.isRunning(entry.bot),
                        modifier = Modifier.clearAndSetSemantics {}
                    )
                }
                Text(
                    text = entry.bot.name,
                    style = MaterialTheme.typography.labelMedium,
                    fontWeight = FontWeight.Normal,
                    color = palette.secondary,
                    textAlign = TextAlign.Center,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.clearAndSetSemantics {}
                )
            }
        }
    }
}

@Composable
private fun AidenHomeOfflineBotsNote(text: String) {
    val palette = AidenTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        Icon(
            imageVector = Icons.Outlined.WifiOff,
            contentDescription = null,
            tint = palette.secondary,
            modifier = Modifier.size(15.dp)
        )
        Text(
            text = text,
            style = MaterialTheme.typography.bodySmall,
            color = palette.secondary
        )
    }
}

@Composable
private fun AidenHomeSpriteSkeletonRow() {
    val loadingDescription = stringResource(R.string.home_bots_loading)
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clearAndSetSemantics { contentDescription = loadingDescription },
        horizontalArrangement = Arrangement.spacedBy(20.dp),
        verticalAlignment = Alignment.Top
    ) {
        repeat(3) {
            Box(
                modifier = Modifier.widthIn(min = 64.dp),
                contentAlignment = Alignment.Center
            ) {
                AidenSkeletonBlock(
                    modifier = Modifier.size(56.dp),
                    width = 56.dp,
                    height = 56.dp,
                    shape = CircleShape
                )
            }
        }
    }
}

@Composable
private fun AidenHomeDigestSection(
    digest: AidenHomeDigest,
    hasBots: Boolean,
    machines: List<AidenHomeMachineSummary>,
    showsSeeAll: Boolean,
    isLoading: Boolean,
    coordinator: AidenRemoteCoordinator?,
    onOpenBot: (AidenHomeBotDigestItem) -> Unit,
    onSeeAll: () -> Unit,
    onOpenBots: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(4.dp)
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 36.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = stringResource(R.string.home_from_your_bots),
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.Medium,
                color = palette.secondary,
                modifier = Modifier
                    .weight(1f)
                    .semantics { heading() }
            )
            if (showsSeeAll) {
                val interaction = remember { MutableInteractionSource() }
                val focused by interaction.collectIsFocusedAsState()
                Surface(
                    onClick = {
                        haptics.selection()
                        onSeeAll()
                    },
                    shape = CircleShape,
                    color = Color.Transparent,
                    border = if (focused) BorderStroke(2.dp, palette.focusRing) else null,
                    interactionSource = interaction,
                    modifier = Modifier
                        .heightIn(min = AidenUi.MinimumTouchTarget)
                        .tactilePress(interaction, targetScale = 0.97f)
                        .semantics { role = Role.Button }
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Text(
                            text = stringResource(R.string.home_see_all_bots),
                            style = MaterialTheme.typography.labelLarge,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.foreground,
                            modifier = Modifier.padding(horizontal = 8.dp)
                        )
                    }
                }
            }
        }
        if (digest.rows.isNotEmpty()) {
            Column(modifier = Modifier.fillMaxWidth()) {
                digest.rows.forEachIndexed { index, item ->
                    AidenHomeDigestRow(
                        item = item,
                        coordinator = coordinator,
                        onOpen = { onOpenBot(item) }
                    )
                    if (index < digest.rows.lastIndex) {
                        HorizontalDivider(
                            thickness = 0.5.dp,
                            color = palette.foreground.copy(alpha = 0.08f),
                            modifier = Modifier.padding(start = 52.dp)
                        )
                    }
                }
            }
        } else {
            when (aidenHomeDigestEmptyMode(hasBots = hasBots, isLoading = isLoading, machines = machines)) {
                AidenHomeDigestEmptyMode.LOADING -> AidenSkeletonList(
                    count = 2,
                    loadingDescription = stringResource(R.string.home_loading_bots)
                )
                AidenHomeDigestEmptyMode.OFFLINE -> Text(
                    text = stringResource(R.string.home_digest_offline),
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary,
                    modifier = Modifier.padding(vertical = 8.dp)
                )
                AidenHomeDigestEmptyMode.NO_BOTS -> AidenHomeNoBotsCard(onOpenBots = onOpenBots)
                AidenHomeDigestEmptyMode.PARTIAL -> Text(
                    text = stringResource(R.string.home_digest_partial),
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary,
                    modifier = Modifier.padding(vertical = 8.dp)
                )
                AidenHomeDigestEmptyMode.QUIET -> Text(
                    text = stringResource(R.string.home_digest_quiet),
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary,
                    modifier = Modifier.padding(vertical = 8.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenHomeDigestRow(
    item: AidenHomeBotDigestItem,
    coordinator: AidenRemoteCoordinator?,
    onOpen: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val lines = remember(item.summaryText) { aidenHomeDigestDisplayLines(item.summaryText) }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .clip(MaterialTheme.shapes.medium)
            .tactilePress(interaction, targetScale = 0.99f)
            .clickable(
                interactionSource = interaction,
                indication = ripple(),
                role = Role.Button,
                onClick = {
                    haptics.selection()
                    onOpen()
                }
            )
            .semantics(mergeDescendants = true) {}
            .padding(vertical = 12.dp),
        verticalAlignment = Alignment.Top,
        horizontalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        Box(Modifier.size(36.dp)) {
            AidenBotCanonicalAvatarView(
                avatar = item.avatar,
                botId = item.botId,
                coordinator = coordinator,
                name = item.botName,
                size = 36.dp,
                working = item.statusKind == AidenHomeDigestStatus.WORKING,
                modifier = Modifier.clearAndSetSemantics {}
            )
        }
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Text(
                    text = item.botName,
                    style = MaterialTheme.typography.bodyLarge,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f)
                )
                if (item.statusLabel.isNotEmpty() && item.statusKind != AidenHomeDigestStatus.UPDATE) {
                    AidenHomeStatusChip(kind = item.statusKind, label = item.statusLabel)
                }
            }
            if (lines.headline.isNotEmpty()) {
                Text(
                    text = lines.headline,
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            if (lines.preview.isNotEmpty()) {
                Text(
                    text = lines.preview,
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
    }
}

@Composable
private fun AidenHomeRecentChatsSection(
    chats: List<AidenHomeRecentChat>,
    showMachine: Boolean,
    onOpenChat: (instanceId: String, chatId: String) -> Unit
) {
    val palette = AidenTheme.palette
    val rows = remember(chats) { aidenHomeRecentChatDisplayRows(chats) }
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        Text(
            text = stringResource(R.string.home_recent_chats_heading),
            style = MaterialTheme.typography.labelLarge,
            fontWeight = FontWeight.Medium,
            color = palette.secondary,
            modifier = Modifier.semantics { heading() }
        )
        Surface(
            shape = RoundedCornerShape(20.dp),
            color = palette.raised,
            border = if (palette.raised == palette.canvas) {
                BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
            } else {
                null
            },
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(modifier = Modifier.fillMaxWidth()) {
                rows.forEachIndexed { index, chat ->
                    AidenHomeRecentChatRow(
                        chat = chat,
                        showMachine = showMachine,
                        onOpen = { onOpenChat(chat.instanceId, chat.chatId) }
                    )
                    if (index < rows.lastIndex) {
                        HorizontalDivider(
                            thickness = 0.5.dp,
                            color = palette.foreground.copy(alpha = 0.08f),
                            modifier = Modifier.padding(start = 46.dp)
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenHomeRecentChatRow(
    chat: AidenHomeRecentChat,
    showMachine: Boolean,
    onOpen: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val statusLabel = when {
        chat.needsYou -> stringResource(R.string.home_status_needs_you)
        chat.isRunning -> stringResource(R.string.home_status_working)
        else -> null
    }
    val secondary = chat.subtitle.ifBlank { chat.workspaceName.orEmpty() }
    val machine = chat.machineName?.takeIf { showMachine && it.isNotBlank() }
    val metaLine = listOfNotNull(
        secondary.takeIf { it.isNotBlank() },
        machine
    ).joinToString(" · ")
    val description = listOfNotNull(
        chat.title.takeIf { it.isNotBlank() },
        metaLine.takeIf { it.isNotBlank() },
        statusLabel
    ).joinToString(", ")

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .tactilePress(interaction, targetScale = 0.99f)
            .clickable(
                interactionSource = interaction,
                indication = ripple(),
                role = Role.Button,
                onClick = {
                    haptics.selection()
                    onOpen()
                }
            )
            .semantics {
                role = Role.Button
                contentDescription = description
            }
            .padding(horizontal = 16.dp, vertical = 12.dp)
    ) {
        Icon(
            imageVector = Icons.Outlined.ChatBubbleOutline,
            contentDescription = null,
            tint = palette.secondary,
            modifier = Modifier
                .size(18.dp)
                .clearAndSetSemantics {}
        )
        Column(
            modifier = Modifier
                .weight(1f)
                .clearAndSetSemantics {},
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            Text(
                text = chat.title,
                style = MaterialTheme.typography.bodyLarge,
                fontWeight = FontWeight.Medium,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            if (metaLine.isNotBlank()) {
                Text(
                    text = metaLine,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
        if (statusLabel != null) {
            Box(Modifier.clearAndSetSemantics {}) {
                AidenHomeStatusChip(
                    kind = if (chat.needsYou) {
                        AidenHomeDigestStatus.NEEDS_YOU
                    } else {
                        AidenHomeDigestStatus.WORKING
                    },
                    label = statusLabel
                )
            }
        }
    }
}

@Composable
private fun AidenHomeNoBotsCard(onOpenBots: () -> Unit) {
    val palette = AidenTheme.palette
    Surface(
        shape = RoundedCornerShape(20.dp),
        color = palette.raised,
        border = if (palette.raised == palette.canvas) {
            BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
        } else {
            null
        },
        modifier = Modifier.fillMaxWidth()
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 16.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp)
        ) {
            Text(
                text = stringResource(R.string.home_digest_no_bots_title),
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground
            )
            Text(
                text = stringResource(R.string.home_digest_no_bots_body),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary
            )
            val interaction = remember { MutableInteractionSource() }
            val focused by interaction.collectIsFocusedAsState()
            val haptics = LocalAidenHaptics.current
            Surface(
                onClick = {
                    haptics.selection()
                    onOpenBots()
                },
                shape = CircleShape,
                color = palette.accentFill.fill,
                contentColor = palette.accentFill.content,
                border = if (focused) BorderStroke(2.dp, palette.focusRing) else null,
                interactionSource = interaction,
                modifier = Modifier
                    .padding(top = 6.dp)
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .tactilePress(interaction, targetScale = 0.97f)
                    .semantics { role = Role.Button }
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Text(
                        text = stringResource(R.string.home_make_first_bot),
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.accentFill.content,
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 10.dp)
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenHomeStatusChip(
    kind: AidenHomeDigestStatus,
    label: String
) {
    val palette = AidenTheme.palette
    val tone: Color = when (kind) {
        AidenHomeDigestStatus.NEEDS_YOU -> palette.warning
        AidenHomeDigestStatus.FAILED -> palette.danger
        AidenHomeDigestStatus.WORKING -> palette.accent
        AidenHomeDigestStatus.UPDATE -> palette.secondary
    }
    val ink: Color = when (kind) {
        AidenHomeDigestStatus.NEEDS_YOU -> palette.warningText
        AidenHomeDigestStatus.FAILED -> palette.dangerText
        AidenHomeDigestStatus.WORKING -> palette.accentText
        AidenHomeDigestStatus.UPDATE -> palette.secondary
    }
    Surface(
        shape = CircleShape,
        color = tone.copy(alpha = 0.12f)
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.SemiBold,
            color = ink,
            maxLines = 1,
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 3.dp)
        )
    }
}

@Composable
private fun AidenHomeBottomArea(
    connectedRuns: List<AidenHomeActiveRunItem>,
    showRunsAccessory: Boolean,
    composerText: String,
    onComposerTextChange: (String) -> Unit,
    starterSuggestions: List<String>,
    selectedMachine: AidenHomeMachineSummary?,
    isFocused: Boolean,
    onFocusedChange: (Boolean) -> Unit,
    onOpenRunOn: () -> Unit,
    onVoiceInput: () -> Unit,
    liveVoiceAvailable: Boolean,
    onStartLiveVoice: (() -> Unit)?,
    onSend: (String, String?) -> Unit,
    onOpenActiveRun: (AidenHomeActiveRunItem) -> Unit,
    notice: String?,
    isSending: Boolean,
    applySystemInsets: Boolean,
    bottomExtraClearance: Dp,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val featherHeight = 28.dp
    Box(
        modifier = modifier
            .fillMaxWidth()
            .drawBehind {
                val featherPx = featherHeight.toPx()
                val fadeBrush = Brush.verticalGradient(
                    colorStops = arrayOf(
                        0.0f to palette.canvas.copy(alpha = 0f),
                        0.55f to palette.canvas.copy(alpha = 0.62f),
                        1.0f to palette.canvas.copy(alpha = 0.92f)
                    ),
                    startY = -featherPx,
                    endY = 0f
                )
                drawRect(
                    brush = fadeBrush,
                    topLeft = Offset(0f, -featherPx),
                    size = Size(size.width, featherPx)
                )
                drawRect(
                    color = palette.canvas.copy(alpha = 0.92f),
                    topLeft = Offset.Zero,
                    size = size
                )
            }
            .then(
                if (applySystemInsets) {
                    Modifier.navigationBarsPadding().imePadding()
                } else {
                    Modifier
                }
            )
            .padding(bottom = bottomExtraClearance),
        contentAlignment = Alignment.BottomCenter
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .aidenReadableWidth(),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            if (showRunsAccessory && connectedRuns.isNotEmpty()) {
                AidenRunningAccessory(
                    runs = connectedRuns,
                    onOpenRun = onOpenActiveRun,
                    modifier = Modifier.padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
                )
            }
            AidenHomeQuickComposer(
                text = composerText,
                onTextChange = onComposerTextChange,
                starterSuggestions = starterSuggestions,
                targetMachine = selectedMachine,
                isFocused = isFocused,
                onFocusedChange = onFocusedChange,
                onOpenRunOn = onOpenRunOn,
                onVoiceInput = onVoiceInput,
                liveVoiceAvailable = liveVoiceAvailable,
                onStartLiveVoice = onStartLiveVoice,
                onSend = { onSend(composerText, selectedMachine?.instanceId) },
                notice = notice,
                isSending = isSending
            )
        }
    }
}

@Composable
private fun AidenHomeQuickComposer(
    text: String,
    onTextChange: (String) -> Unit,
    starterSuggestions: List<String>,
    targetMachine: AidenHomeMachineSummary?,
    isFocused: Boolean,
    onFocusedChange: (Boolean) -> Unit,
    onOpenRunOn: () -> Unit,
    onVoiceInput: () -> Unit,
    liveVoiceAvailable: Boolean,
    onStartLiveVoice: (() -> Unit)?,
    onSend: () -> Unit,
    notice: String?,
    isSending: Boolean
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val reduceMotion = aidenReduceMotion()
    val lifecycleState by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    val isResumed = lifecycleState.isAtLeast(Lifecycle.State.RESUMED)
    val isTalkBackEnabled = rememberHomeTalkBackEnabled()

    val defaultPlaceholder = starterSuggestions.firstOrNull().orEmpty()
    var placeholderIndex by rememberSaveable { mutableIntStateOf(0) }
    val placeholderAlpha = remember { Animatable(1f) }
    val shouldCycle = AidenHomePlaceholderCycle.shouldCycle(
        promptCount = starterSuggestions.size,
        isFocused = isFocused,
        text = text,
        reduceMotion = reduceMotion,
        isResumed = isResumed,
        isTalkBackEnabled = isTalkBackEnabled
    )

    LaunchedEffect(shouldCycle, starterSuggestions.size) {
        if (placeholderAlpha.value < 1f) {
            if (reduceMotion) {
                placeholderAlpha.snapTo(1f)
            } else {
                placeholderAlpha.animateTo(
                    targetValue = 1f,
                    animationSpec = tween(
                        durationMillis = AidenHomePlaceholderCycle.RESTORE_DURATION_MILLIS,
                        easing = FastOutSlowInEasing
                    )
                )
            }
        }
        if (!shouldCycle) return@LaunchedEffect
        while (true) {
            delay(AidenHomePlaceholderCycle.HOLD_DURATION_MILLIS)
            placeholderAlpha.animateTo(
                targetValue = 0f,
                animationSpec = tween(
                    durationMillis = AidenHomePlaceholderCycle.FADE_OUT_DURATION_MILLIS,
                    easing = FastOutSlowInEasing
                )
            )
            placeholderIndex = AidenHomePlaceholderCycle.nextIndex(placeholderIndex, starterSuggestions.size)
            placeholderAlpha.animateTo(
                targetValue = 1f,
                animationSpec = tween(
                    durationMillis = AidenHomePlaceholderCycle.FADE_IN_DURATION_MILLIS,
                    easing = FastOutSlowInEasing
                )
            )
        }
    }

    val activePlaceholder = AidenHomePlaceholderCycle.promptAt(
        prompts = starterSuggestions,
        index = placeholderIndex,
        fallback = defaultPlaceholder
    )
    val voiceDescription = stringResource(R.string.home_composer_voice_cd)
    val sendDescription = stringResource(R.string.home_composer_send_cd)
    val liveVoiceDescription = stringResource(R.string.live_voice_entry_cd)
    val targetLabel = targetMachine?.name ?: stringResource(R.string.home_composer_run_on)
    val targetConnected = targetMachine?.isConnected == true
    val targetDescription = stringResource(R.string.home_composer_target_cd, targetLabel)
    val canSend = text.isNotBlank() && targetMachine != null && !isSending
    val actionMode = aidenHomePrimaryActionMode(
        text = text,
        canSend = canSend,
        liveVoiceAvailable = liveVoiceAvailable,
        hasLiveVoiceHandler = onStartLiveVoice != null
    )
    val showTargetChip = isFocused || text.isNotEmpty()
    val voiceInteraction = remember { MutableInteractionSource() }
    val voiceFocused by voiceInteraction.collectIsFocusedAsState()
    val primaryInteraction = remember { MutableInteractionSource() }
    val primaryFocused by primaryInteraction.collectIsFocusedAsState()

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        AnimatedVisibility(
            visible = showTargetChip,
            enter = if (reduceMotion) {
                fadeIn(snap())
            } else {
                fadeIn(AidenMotion.short(false)) + slideInVertically(AidenMotion.spatial(false)) { it / 2 }
            },
            exit = if (reduceMotion) {
                fadeOut(snap())
            } else {
                fadeOut(AidenMotion.short(false)) + slideOutVertically(AidenMotion.spatial(false)) { it / 2 }
            }
        ) {
            AidenHomeTargetChip(
                label = targetLabel,
                connected = targetConnected,
                contentDescription = targetDescription,
                onClick = {
                    haptics.selection()
                    onOpenRunOn()
                }
            )
        }

        Surface(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 52.dp),
            shape = RoundedCornerShape(28.dp),
            color = palette.raised,
            border = BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f)),
            shadowElevation = 1.dp
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = 16.dp, end = 4.dp, top = 2.dp, bottom = 2.dp),
                verticalAlignment = Alignment.Bottom
            ) {
                BasicTextField(
                    value = text,
                    onValueChange = onTextChange,
                    textStyle = MaterialTheme.typography.bodyLarge.copy(color = palette.foreground),
                    cursorBrush = SolidColor(palette.accent),
                    maxLines = 4,
                    keyboardOptions = KeyboardOptions(
                        capitalization = KeyboardCapitalization.Sentences,
                        imeAction = if (canSend) ImeAction.Send else ImeAction.Default
                    ),
                    keyboardActions = KeyboardActions(onSend = { if (canSend) onSend() }),
                    modifier = Modifier
                        .weight(1f)
                        .heightIn(min = 48.dp)
                        .onFocusChanged { onFocusedChange(it.isFocused) }
                        .padding(end = 4.dp, top = 11.dp, bottom = 11.dp)
                        .semantics { contentDescription = defaultPlaceholder },
                    decorationBox = { innerTextField ->
                        Box(contentAlignment = Alignment.CenterStart) {
                            if (text.isEmpty()) {
                                Text(
                                    text = activePlaceholder,
                                    style = MaterialTheme.typography.bodyLarge,
                                    color = palette.secondary,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier
                                        .graphicsLayer { alpha = placeholderAlpha.value }
                                        .clearAndSetSemantics {}
                                )
                            }
                            innerTextField()
                        }
                    }
                )
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(44.dp)
                        .clip(CircleShape)
                        .tactilePress(voiceInteraction, targetScale = 0.92f)
                        .then(if (voiceFocused) Modifier.border(2.dp, palette.focusRing, CircleShape) else Modifier)
                        .clickable(
                            interactionSource = voiceInteraction,
                            indication = ripple(bounded = true),
                            role = Role.Button,
                            onClick = onVoiceInput
                        )
                        .semantics {
                            role = Role.Button
                            contentDescription = voiceDescription
                        }
                ) {
                    Icon(
                        imageVector = Icons.Outlined.Mic,
                        contentDescription = null,
                        tint = palette.foreground,
                        modifier = Modifier.size(20.dp)
                    )
                }
                val primaryEnabled = actionMode != AidenHomePrimaryActionMode.DISABLED_SEND
                val primaryFill by animateColorAsState(
                    targetValue = if (primaryEnabled) {
                        palette.accentFill.fill
                    } else {
                        palette.foreground.copy(alpha = 0.08f)
                    },
                    animationSpec = AidenMotion.nonSpatial(reduceMotion),
                    label = "home_composer_primary_fill"
                )
                val primaryDescription = if (actionMode == AidenHomePrimaryActionMode.LIVE_VOICE) {
                    liveVoiceDescription
                } else {
                    sendDescription
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(44.dp)
                        .clip(CircleShape)
                        .tactilePress(primaryInteraction, targetScale = 0.92f)
                        .then(if (primaryFocused) Modifier.border(2.dp, palette.focusRing, CircleShape) else Modifier)
                        .clickable(
                            enabled = primaryEnabled,
                            interactionSource = primaryInteraction,
                            indication = ripple(bounded = true),
                            role = Role.Button,
                            onClick = {
                                when (actionMode) {
                                    AidenHomePrimaryActionMode.SEND -> {
                                        haptics.impactLight()
                                        onSend()
                                    }
                                    AidenHomePrimaryActionMode.LIVE_VOICE -> {
                                        haptics.impactLight()
                                        onStartLiveVoice?.invoke()
                                    }
                                    AidenHomePrimaryActionMode.DISABLED_SEND -> Unit
                                }
                            }
                        )
                        .semantics {
                            role = Role.Button
                            contentDescription = primaryDescription
                        }
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(36.dp)
                            .clip(CircleShape)
                            .background(primaryFill)
                    ) {
                        AnimatedContent(
                            targetState = actionMode,
                            transitionSpec = {
                                if (reduceMotion) {
                                    EnterTransition.None togetherWith ExitTransition.None
                                } else {
                                    (
                                        scaleIn(AidenMotion.snappy(false), initialScale = 0.82f) +
                                            fadeIn(AidenMotion.short(false))
                                        ).togetherWith(
                                        scaleOut(AidenMotion.snappy(false), targetScale = 0.82f) +
                                            fadeOut(AidenMotion.short(false))
                                    )
                                }
                            },
                            label = "home_composer_primary_icon"
                        ) { mode ->
                            when (mode) {
                                AidenHomePrimaryActionMode.LIVE_VOICE -> Icon(
                                    imageVector = Icons.Default.GraphicEq,
                                    contentDescription = null,
                                    tint = palette.accentFill.content,
                                    modifier = Modifier.size(18.dp)
                                )
                                AidenHomePrimaryActionMode.SEND -> Icon(
                                    imageVector = Icons.Rounded.ArrowUpward,
                                    contentDescription = null,
                                    tint = palette.accentFill.content,
                                    modifier = Modifier.size(18.dp)
                                )
                                AidenHomePrimaryActionMode.DISABLED_SEND -> Icon(
                                    imageVector = Icons.Rounded.ArrowUpward,
                                    contentDescription = null,
                                    tint = palette.secondary.copy(alpha = 0.55f),
                                    modifier = Modifier.size(18.dp)
                                )
                            }
                        }
                    }
                }
            }
        }

        if (notice != null) {
            Text(
                text = notice,
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                modifier = Modifier.padding(horizontal = 12.dp)
            )
        } else if (isSending) {
            val sendingText = targetMachine?.let {
                stringResource(R.string.home_composer_starting_on, it.name)
            } ?: stringResource(R.string.home_composer_starting)
            Text(
                text = sendingText,
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                modifier = Modifier.padding(horizontal = 12.dp)
            )
        }
    }
}

@Composable
private fun rememberHomeTalkBackEnabled(): Boolean {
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
private fun AidenHomeTargetChip(
    label: String,
    connected: Boolean,
    contentDescription: String,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    Box(
        contentAlignment = Alignment.CenterStart,
        modifier = Modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .clip(CircleShape)
            .tactilePress(interaction, targetScale = 0.97f)
            .clickable(
                interactionSource = interaction,
                indication = ripple(),
                role = Role.Button,
                onClick = onClick
            )
            .semantics {
                role = Role.Button
                this.contentDescription = contentDescription
            }
    ) {
        Surface(
            shape = CircleShape,
            color = palette.raised,
            border = if (focused) {
                BorderStroke(2.dp, palette.focusRing)
            } else {
                BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
            },
            shadowElevation = 1.dp
        ) {
            Row(
                modifier = Modifier
                    .clearAndSetSemantics {}
                    .padding(horizontal = 12.dp, vertical = 7.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                Box(
                    modifier = Modifier
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(
                            if (connected) palette.success else palette.secondary.copy(alpha = 0.55f)
                        )
                )
                Text(
                    text = label,
                    style = MaterialTheme.typography.labelMedium,
                    fontWeight = FontWeight.Medium,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.widthIn(max = 180.dp)
                )
                Icon(
                    imageVector = Icons.Default.KeyboardArrowDown,
                    contentDescription = null,
                    tint = palette.secondary,
                    modifier = Modifier.size(15.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenHomeSolidPill(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    leadingIcon: ImageVector? = null
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    Surface(
        onClick = onClick,
        shape = CircleShape,
        color = palette.accentFill.fill,
        contentColor = palette.accentFill.content,
        border = if (focused) BorderStroke(2.dp, palette.focusRing) else null,
        interactionSource = interaction,
        modifier = modifier
            .heightIn(min = 48.dp)
            .tactilePress(interaction, targetScale = 0.97f)
            .semantics { role = Role.Button }
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 20.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            if (leadingIcon != null) {
                Icon(
                    imageVector = leadingIcon,
                    contentDescription = null,
                    tint = palette.accentFill.content,
                    modifier = Modifier.size(18.dp)
                )
            }
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = palette.accentFill.content,
                maxLines = 1
            )
        }
    }
}
