package sbtbiswas.AidenOnTheGo.features.shell

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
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
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.Mic
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.WifiOff
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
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
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotCanonicalAvatarView
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIconGlyph
import sbtbiswas.AidenOnTheGo.models.AidenHomeActiveRunItem
import sbtbiswas.AidenOnTheGo.models.AidenHomeBotDigestItem
import sbtbiswas.AidenOnTheGo.models.AidenHomeBotEntry
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigest
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigestBuilder
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigestCopy
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigestStatus
import sbtbiswas.AidenOnTheGo.models.AidenHomeFeedEntry
import sbtbiswas.AidenOnTheGo.models.AidenHomeMachineSummary
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.time.Instant
import java.util.Locale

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

/** The newest few recent chats Home renders below its Bots digest. */
internal fun aidenHomeRecentChatDisplayRows(
    chats: List<AidenHomeRecentChat>
): List<AidenHomeRecentChat> = chats.take(AIDEN_HOME_RECENT_CHAT_LIMIT)

/** Everything the v3 Home screen renders. Built by the shell from the session, Bots and active runs. */
data class AidenHomeScreenState(
    val machines: List<AidenHomeMachineSummary> = emptyList(),
    val bots: List<AidenHomeBotEntry> = emptyList(),
    val feed: List<AidenHomeFeedEntry> = emptyList(),
    val activeRuns: List<AidenHomeActiveRunItem> = emptyList(),
    val selectedMachineId: String? = null,
    val name: String? = null,
    val lastVisit: Instant? = null,
    val now: Instant = Instant.now(),
    /** Chats waiting on an approval or question, summed into the Needs you callout. */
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
 * The v3 Home screen, matching iOS `AidenHomeView` and the concept-01 capture:
 * the calm unpaired shell, the paired greeting and status, the "From your Bots"
 * digest, the floating inline quick composer, and the active-runs accessory.
 */
@Composable
fun AidenHomeScreen(
    state: AidenHomeScreenState,
    modifier: Modifier = Modifier,
    actions: AidenHomeActions = AidenHomeActions(),
    coordinator: AidenRemoteCoordinator? = null,
    showTopBar: Boolean = true,
    applyBottomSystemInsets: Boolean = true
) {
    val palette = AidenTheme.palette
    val copy = rememberAidenHomeDigestCopy()
    val runOnCopy = rememberAidenRunOnCopy()
    val haptics = LocalAidenHaptics.current

    val visibleBots = remember(state.bots, state.hiddenMachineIds) {
        state.bots.filter { it.instanceId !in state.hiddenMachineIds }
    }
    val digest = remember(visibleBots, state.feed, state.machines, state.now, state.lastVisit, copy) {
        AidenHomeDigestBuilder.buildDigest(
            bots = visibleBots,
            feed = state.feed,
            machines = state.machines,
            now = state.now,
            since = state.lastVisit,
            copy = copy
        )
    }
    val greeting = remember(state.now, state.name, copy) {
        AidenHomeDigestBuilder.greeting(state.now, state.name, copy = copy)
    }
    val needsYouBots = digest.needsYouCount
    val needsYouTotal = state.inboxNeedsYouCount ?: (needsYouBots + state.waitingChats)
    val statusSubtitle = remember(state.machines, needsYouBots, state.waitingChats, copy) {
        AidenHomeDigestBuilder.statusSubtitle(
            machines = state.machines,
            needsYouBots = needsYouBots,
            waitingChats = state.waitingChats,
            copy = copy
        )
    }
    val starterSuggestions = remember(copy) { AidenHomeDigestBuilder.starterSuggestions(copy) }
    val sprites = remember(visibleBots) { AidenHomeDigestBuilder.sprites(visibleBots) }
    val workedWhileAway = digest.hasNewSince(state.lastVisit)
    val calloutFallback = stringResource(R.string.home_needs_you_fallback)
    val calloutDetail = AidenHomeDigestBuilder
        .needsYouDetail(state.waitingChats, needsYouBots, copy)
        .ifBlank {
            if (needsYouTotal > 0) {
                String.format(Locale.ROOT, calloutFallback, needsYouTotal)
            } else {
                ""
            }
        }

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

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(palette.canvas)
    ) {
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
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .aidenReadableWidth()
                        .verticalScroll(rememberScrollState())
                ) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = AidenUi.ScreenGutter, vertical = 8.dp),
                        verticalArrangement = Arrangement.spacedBy(16.dp)
                    ) {
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text(
                                text = greeting,
                                style = MaterialTheme.typography.headlineLarge,
                                color = palette.foreground,
                                modifier = Modifier.semantics { heading() }
                            )
                            Text(
                                text = statusSubtitle,
                                style = MaterialTheme.typography.bodyMedium,
                                color = palette.secondary
                            )
                            if (workedWhileAway) {
                                Text(
                                    text = stringResource(R.string.home_away_working),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.secondary
                                )
                            }
                        }
                        if (sprites.isNotEmpty()) {
                            AidenHomeSpriteRow(
                                entries = sprites,
                                machines = state.machines,
                                coordinator = coordinator,
                                onOpen = actions.onOpenBotSprite
                            )
                        }
                        if (sprites.isNotEmpty() && state.machines.none { it.isConnected }) {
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
                                    text = stringResource(R.string.home_offline_bots),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.secondary
                                )
                            }
                        }
                        if (needsYouTotal > 0) {
                            AidenHomeNeedsYouCallout(
                                detail = calloutDetail,
                                onCatchUp = {
                                    haptics.selection()
                                    actions.onCatchUp()
                                }
                            )
                        }
                        AidenHomeDigestSection(
                            digest = digest,
                            showMachine = state.showsMachineBadges,
                            hasBots = visibleBots.isNotEmpty(),
                            isLoading = state.isLoadingBots,
                            coordinator = coordinator,
                            onOpenBot = actions.onOpenBot,
                            onSeeAllBots = actions.onSeeAllBots,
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
                }
                AidenHomeBottomArea(
                    connectedRuns = connectedRuns,
                    composerText = state.composerText,
                    onComposerTextChange = actions.onComposerTextChange,
                    starterSuggestions = starterSuggestions,
                    selectedMachine = selectedMachine,
                    onOpenRunOn = { showsRunOnSheet = true },
                    onVoiceInput = {
                        haptics.selection()
                        actions.onVoiceInput()
                    },
                    onSend = actions.onSend,
                    onOpenActiveRun = actions.onOpenActiveRun,
                    notice = state.composerNotice,
                    isSending = state.isSending,
                    applySystemInsets = applyBottomSystemInsets
                )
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
    contentColor: Color = AidenTheme.palette.foreground
) {
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    Surface(
        onClick = {
            haptics.selection()
            onClick()
        },
        shape = CircleShape,
        color = containerColor,
        contentColor = contentColor,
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
                tint = contentColor,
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
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Box(
        modifier = modifier
            .then(if (applySystemInsets) Modifier.navigationBarsPadding() else Modifier)
            .padding(horizontal = 32.dp),
        contentAlignment = Alignment.Center
    ) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp)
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
            Surface(
                onClick = {
                    haptics.selection()
                    onOpenRunOn()
                },
                shape = CircleShape,
                color = palette.raised,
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
    coordinator: AidenRemoteCoordinator?,
    onOpen: (AidenHomeBotEntry) -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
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
            Column(
                modifier = Modifier
                    .widthIn(min = 64.dp)
                    .clip(MaterialTheme.shapes.medium)
                    .clickable(
                        role = Role.Button,
                        interactionSource = interaction,
                        indication = ripple()
                    ) {
                        haptics.selection()
                        onOpen(entry)
                    }
                    .tactilePress(interaction, targetScale = 0.95f)
                    .semantics(mergeDescendants = true) {}
                    .padding(vertical = 4.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                Box(Modifier.size(56.dp)) {
                    AidenBotCanonicalAvatarView(
                        avatar = entry.bot.avatar,
                        botId = entry.bot.id,
                        coordinator = coordinator,
                        name = entry.bot.name,
                        size = 56.dp,
                        working = online && AidenHomeDigestBuilder.isRunning(entry.bot),
                        modifier = Modifier
                            .clip(CircleShape)
                            .clearAndSetSemantics {}
                    )
                }
                Text(
                    text = entry.bot.name,
                    style = MaterialTheme.typography.labelMedium,
                    color = if (online) palette.secondary else palette.secondary.copy(alpha = 0.7f),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
    }
}

@Composable
private fun AidenHomeNeedsYouCallout(
    detail: String,
    onCatchUp: () -> Unit
) {
    val palette = AidenTheme.palette
    Surface(
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        modifier = Modifier.fillMaxWidth()
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 14.dp, end = 10.dp, top = 10.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(32.dp)
                    .clip(CircleShape)
                    .background(palette.warning.copy(alpha = 0.12f)),
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    imageVector = Icons.Default.Warning,
                    contentDescription = null,
                    tint = palette.warningText,
                    modifier = Modifier.size(18.dp)
                )
            }
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                Text(
                    text = stringResource(R.string.home_needs_you_title),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground
                )
                Text(
                    text = detail,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
            }
            AidenHomeSolidPill(
                label = stringResource(R.string.home_catch_up),
                onClick = onCatchUp
            )
        }
    }
}

@Composable
private fun AidenHomeDigestSection(
    digest: AidenHomeDigest,
    showMachine: Boolean,
    hasBots: Boolean,
    isLoading: Boolean,
    coordinator: AidenRemoteCoordinator?,
    onOpenBot: (AidenHomeBotDigestItem) -> Unit,
    onSeeAllBots: () -> Unit,
    onOpenBots: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = stringResource(R.string.home_from_your_bots),
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = palette.secondary,
                modifier = Modifier
                    .weight(1f)
                    .semantics { heading() }
            )
            if (digest.hasMore) {
                val interaction = remember { MutableInteractionSource() }
                Surface(
                    onClick = {
                        haptics.selection()
                        onSeeAllBots()
                    },
                    shape = CircleShape,
                    color = Color.Transparent,
                    interactionSource = interaction,
                    modifier = Modifier
                        .heightIn(min = 48.dp)
                        .tactilePress(interaction, targetScale = 0.97f)
                        .semantics { role = Role.Button }
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Text(
                            text = stringResource(R.string.home_see_all_bots),
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.accentText,
                            modifier = Modifier.padding(horizontal = 8.dp)
                        )
                    }
                }
            }
        }
        when {
            isLoading && digest.rows.isEmpty() -> AidenSkeletonList(
                count = 2,
                loadingDescription = stringResource(R.string.home_loading_bots)
            )
            digest.rows.isNotEmpty() -> Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                digest.rows.forEach { item ->
                    AidenHomeDigestCard(
                        item = item,
                        showMachine = showMachine,
                        coordinator = coordinator,
                        onOpen = { onOpenBot(item) }
                    )
                }
            }
            !hasBots -> AidenHomeNoBotsCard(onOpenBots = onOpenBots)
            else -> Text(
                text = stringResource(R.string.home_digest_quiet),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary,
                modifier = Modifier.padding(horizontal = 4.dp, vertical = 4.dp)
            )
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
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary,
            modifier = Modifier.semantics { heading() }
        )
        Column(
            modifier = Modifier.fillMaxWidth(),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            rows.forEach { chat ->
                AidenHomeRecentChatCard(
                    chat = chat,
                    showMachine = showMachine,
                    onOpen = { onOpenChat(chat.instanceId, chat.chatId) }
                )
            }
        }
    }
}

@Composable
private fun AidenHomeRecentChatCard(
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
    val description = listOfNotNull(
        chat.title.takeIf { it.isNotBlank() },
        secondary.takeIf { it.isNotBlank() },
        machine,
        statusLabel
    ).joinToString(", ")
    val shape = MaterialTheme.shapes.large
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .clip(shape)
            .background(palette.raised)
            .tactilePress(interaction, targetScale = 0.985f)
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
            .padding(horizontal = 14.dp, vertical = 10.dp)
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clearAndSetSemantics {}
        ) {
            Icon(
                imageVector = Icons.Outlined.ChatBubbleOutline,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(18.dp)
            )
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                Text(
                    text = chat.title,
                    style = MaterialTheme.typography.bodyLarge,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                if (secondary.isNotBlank() || machine != null) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        if (secondary.isNotBlank()) {
                            Text(
                                text = secondary,
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f, fill = false)
                            )
                        }
                        if (machine != null) {
                            AidenHomeMachineBadge(name = machine)
                        }
                    }
                }
            }
            if (statusLabel != null) {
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
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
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
            val haptics = LocalAidenHaptics.current
            Surface(
                onClick = {
                    haptics.selection()
                    onOpenBots()
                },
                shape = CircleShape,
                color = palette.accentFill.fill,
                contentColor = palette.accentFill.content,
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
private fun AidenHomeDigestCard(
    item: AidenHomeBotDigestItem,
    showMachine: Boolean,
    coordinator: AidenRemoteCoordinator?,
    onOpen: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    Surface(
        onClick = {
            haptics.selection()
            onOpen()
        },
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        interactionSource = interaction,
        modifier = Modifier
            .fillMaxWidth()
            .tactilePress(interaction, targetScale = 0.985f)
            .semantics(mergeDescendants = true) {}
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 64.dp)
                .padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.Top,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Box(Modifier.size(40.dp)) {
                AidenBotCanonicalAvatarView(
                    avatar = item.avatar,
                    botId = item.botId,
                    coordinator = coordinator,
                    name = item.botName,
                    size = 40.dp,
                    working = item.statusKind == AidenHomeDigestStatus.WORKING,
                    modifier = Modifier
                        .clip(CircleShape)
                        .clearAndSetSemantics {}
                )
            }
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text(
                        text = item.botName,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    if (item.statusLabel.isNotEmpty()) {
                        AidenHomeStatusChip(kind = item.statusKind, label = item.statusLabel)
                    }
                }
                Text(
                    text = item.summaryText,
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.foreground,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    if (showMachine && item.machineName.isNotBlank()) {
                        AidenHomeMachineBadge(name = item.machineName)
                    }
                    if (item.unread) {
                        Box(
                            modifier = Modifier
                                .size(6.dp)
                                .clip(CircleShape)
                                .background(palette.accent)
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    Text(
                        text = item.relativeTime,
                        style = MaterialTheme.typography.labelSmall,
                        color = palette.secondary,
                        maxLines = 1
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
        Row(
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(5.dp)
                    .clip(CircleShape)
                    .background(tone)
            )
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.SemiBold,
                color = ink,
                maxLines = 1
            )
        }
    }
}

@Composable
private fun AidenHomeMachineBadge(name: String) {
    val palette = AidenTheme.palette
    Surface(
        shape = CircleShape,
        color = palette.canvas
    ) {
        Text(
            text = name,
            style = MaterialTheme.typography.labelSmall,
            color = palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp)
        )
    }
}

@Composable
private fun AidenHomeBottomArea(
    connectedRuns: List<AidenHomeActiveRunItem>,
    composerText: String,
    onComposerTextChange: (String) -> Unit,
    starterSuggestions: List<String>,
    selectedMachine: AidenHomeMachineSummary?,
    onOpenRunOn: () -> Unit,
    onVoiceInput: () -> Unit,
    onSend: (String, String?) -> Unit,
    onOpenActiveRun: (AidenHomeActiveRunItem) -> Unit,
    notice: String?,
    isSending: Boolean,
    applySystemInsets: Boolean
) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .then(
                if (applySystemInsets) {
                    Modifier.navigationBarsPadding().imePadding()
                } else {
                    Modifier
                }
            )
            .aidenReadableWidth(),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        if (connectedRuns.isNotEmpty()) {
            AidenRunningAccessory(
                runs = connectedRuns,
                onOpenRun = onOpenActiveRun,
                modifier = Modifier.padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
            )
        }
        if (composerText.isBlank() && starterSuggestions.isNotEmpty()) {
            AidenHomeStarterRow(
                suggestions = starterSuggestions,
                onPick = onComposerTextChange,
                modifier = Modifier.padding(top = 4.dp)
            )
        }
        AidenHomeQuickComposer(
            text = composerText,
            onTextChange = onComposerTextChange,
            targetMachine = selectedMachine,
            onOpenRunOn = onOpenRunOn,
            onVoiceInput = onVoiceInput,
            onSend = { onSend(composerText, selectedMachine?.instanceId) },
            notice = notice,
            isSending = isSending
        )
    }
}

@Composable
private fun AidenHomeStarterRow(
    suggestions: List<String>,
    onPick: (String) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    Row(
        modifier = modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = AidenUi.ScreenGutter),
        horizontalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        suggestions.forEach { suggestion ->
            val interaction = remember(suggestion) { MutableInteractionSource() }
            Surface(
                onClick = {
                    haptics.selection()
                    onPick(suggestion)
                },
                shape = CircleShape,
                color = palette.raised,
                interactionSource = interaction,
                modifier = Modifier
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .tactilePress(interaction, targetScale = 0.97f)
                    .semantics { role = Role.Button }
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Text(
                        text = suggestion,
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.Medium,
                        color = palette.secondary,
                        maxLines = 1,
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp)
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenHomeQuickComposer(
    text: String,
    onTextChange: (String) -> Unit,
    targetMachine: AidenHomeMachineSummary?,
    onOpenRunOn: () -> Unit,
    onVoiceInput: () -> Unit,
    onSend: () -> Unit,
    notice: String?,
    isSending: Boolean
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val placeholder = stringResource(R.string.home_composer_placeholder)
    val voiceDescription = stringResource(R.string.home_composer_voice_cd)
    val sendDescription = stringResource(R.string.home_composer_send_cd)
    val targetLabel = targetMachine?.name ?: stringResource(R.string.home_composer_run_on)
    val targetConnected = targetMachine?.isConnected == true
    val targetDescription = stringResource(R.string.home_composer_target_cd, targetLabel)
    val canSend = text.isNotBlank() && targetMachine != null && !isSending
    val chipInteraction = remember { MutableInteractionSource() }
    val sendInteraction = remember { MutableInteractionSource() }
    val voiceInteraction = remember { MutableInteractionSource() }

    Surface(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 8.dp),
        shape = RoundedCornerShape(AidenUi.ComposerRadius),
        color = palette.raised,
        shadowElevation = 3.dp
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 12.dp, end = 8.dp, top = 6.dp, bottom = 8.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(end = 4.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Surface(
                    onClick = {
                        haptics.selection()
                        onOpenRunOn()
                    },
                    shape = CircleShape,
                    color = palette.canvas,
                    interactionSource = chipInteraction,
                    modifier = Modifier
                        .heightIn(min = AidenUi.MinimumTouchTarget)
                        .tactilePress(chipInteraction, targetScale = 0.97f)
                        .semantics {
                            role = Role.Button
                            contentDescription = targetDescription
                        }
                ) {
                    Row(
                        modifier = Modifier
                            .clearAndSetSemantics {}
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp)
                    ) {
                        Box(
                            modifier = Modifier
                                .size(7.dp)
                                .clip(CircleShape)
                                .background(
                                    if (targetConnected) palette.success else palette.secondary.copy(alpha = 0.6f)
                                )
                        )
                        Text(
                            text = targetLabel,
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.Medium,
                            color = palette.foreground,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.widthIn(max = 160.dp)
                        )
                        Icon(
                            imageVector = Icons.Default.KeyboardArrowDown,
                            contentDescription = null,
                            tint = palette.secondary,
                            modifier = Modifier.size(14.dp)
                        )
                    }
                }
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.Bottom,
                horizontalArrangement = Arrangement.spacedBy(4.dp)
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
                        .padding(horizontal = 6.dp, vertical = 10.dp)
                        .semantics { contentDescription = placeholder },
                    decorationBox = { innerTextField ->
                        Box(contentAlignment = Alignment.CenterStart) {
                            if (text.isEmpty()) {
                                Text(
                                    text = placeholder,
                                    style = MaterialTheme.typography.bodyLarge,
                                    color = palette.secondary,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.clearAndSetSemantics {}
                                )
                            }
                            innerTextField()
                        }
                    }
                )
                Surface(
                    onClick = {
                        haptics.selection()
                        onVoiceInput()
                    },
                    shape = CircleShape,
                    color = palette.canvas,
                    contentColor = palette.foreground,
                    interactionSource = voiceInteraction,
                    modifier = Modifier
                        .size(48.dp)
                        .tactilePress(voiceInteraction, targetScale = 0.92f)
                        .semantics {
                            role = Role.Button
                            contentDescription = voiceDescription
                        }
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = Icons.Outlined.Mic,
                            contentDescription = null,
                            tint = palette.foreground,
                            modifier = Modifier.size(21.dp)
                        )
                    }
                }
                val sendFill = if (canSend) palette.accentFill.fill else palette.accentFill.fill.copy(alpha = 0.38f)
                val sendInk = if (canSend) palette.accentFill.content else palette.accentFill.content.copy(alpha = 0.6f)
                Surface(
                    onClick = {
                        if (canSend) {
                            haptics.impactLight()
                            onSend()
                        }
                    },
                    enabled = canSend,
                    shape = CircleShape,
                    color = sendFill,
                    contentColor = palette.accentFill.content,
                    interactionSource = sendInteraction,
                    modifier = Modifier
                        .size(48.dp)
                        .tactilePress(sendInteraction, targetScale = 0.92f)
                        .semantics {
                            role = Role.Button
                            contentDescription = sendDescription
                        }
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = Icons.AutoMirrored.Filled.Send,
                            contentDescription = null,
                            tint = sendInk,
                            modifier = Modifier.size(20.dp)
                        )
                    }
                }
            }
            if (notice != null) {
                Text(
                    text = notice,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp)
                )
            } else if (isSending) {
                val sendingText = targetMachine?.let {
                    stringResource(R.string.home_composer_starting_on, it.name)
                } ?: stringResource(R.string.home_composer_starting)
                Text(
                    text = sendingText,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp)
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
    Surface(
        onClick = onClick,
        shape = CircleShape,
        color = palette.accentFill.fill,
        contentColor = palette.accentFill.content,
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
