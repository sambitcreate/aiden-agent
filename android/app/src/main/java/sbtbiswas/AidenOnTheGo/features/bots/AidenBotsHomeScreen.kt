package sbtbiswas.AidenOnTheGo.features.bots

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.SdStorage
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.SearchOff
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material.icons.filled.WifiOff
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import sbtbiswas.AidenOnTheGo.notifications.AidenScheduledRunNotifier
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.annotation.StringRes
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.chat.AidenPowerSaveScope
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIcon
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import java.time.Duration
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.temporal.ChronoUnit
import java.util.Locale

enum class AidenBotsHomeContentState {
    LOADING,
    ERROR,
    EMPTY,
    NO_RESULTS,
    CONTENT
}

fun aidenBotsHomeContentState(
    hasSnapshot: Boolean,
    totalBotCount: Int,
    hasQuery: Boolean,
    filteredBotCount: Int,
    hasError: Boolean = false,
    /** The Mac is unreachable: with nothing saved there is nothing more to wait for. */
    isOffline: Boolean = false
): AidenBotsHomeContentState {
    if (!hasSnapshot && (hasError || isOffline)) return AidenBotsHomeContentState.ERROR
    if (!hasSnapshot) return AidenBotsHomeContentState.LOADING
    if (totalBotCount == 0) return AidenBotsHomeContentState.EMPTY
    if (hasQuery && filteredBotCount == 0) return AidenBotsHomeContentState.NO_RESULTS
    return AidenBotsHomeContentState.CONTENT
}

/** One Bot row on the home list. */
data class AidenBotHomeRow(
    val bot: AidenBotSummary,
    val conversation: AidenBotConversationItem?
) {
    /** A Bot waiting on the person (revision 68) isn't shown as working. */
    val isWorking: Boolean
        get() = !bot.needsYou && (
            bot.sessionState == AidenBotSessionState.RUNNING ||
                (conversation != null && conversation.activityState != AidenBotConversationActivityState.IDLE)
            )

    /** The line under the name: what needs the person first, then the last message, then the subtitle. */
    val preview: String get() = previewText()

    fun previewText(
        needsYourOk: String = "Needs your OK",
        waitingOnComputer: String = "Waiting for your OK on your computer",
        sayHiFormat: String = "Say hi to %1\$s",
        locale: Locale = Locale.getDefault()
    ): String {
        // Revision 68: the Mac says the Bot waits on the person. An approval this phone can
        // see says more below, so it keeps its own line.
        if (bot.needsYou && conversation?.activityState != AidenBotConversationActivityState.WAITING_FOR_APPROVAL) {
            return AidenBotSessionCopy.WAITING_FOR_YOU
        }
        when (bot.sessionState) {
            AidenBotSessionState.INTERRUPTED -> return AidenBotSessionCopy.INTERRUPTED_ROW
            // Revision 37: a Bot the person paused (only `bot:handoffs` phones are told).
            AidenBotSessionState.PAUSED -> return AidenBotSessionCopy.PAUSED_ROW
            AidenBotSessionState.NEEDS_MODEL -> return AidenBotSessionCopy.NEEDS_MODEL
            else -> {}
        }
        val conv = conversation
        if (conv?.activityState == AidenBotConversationActivityState.WAITING_FOR_APPROVAL) {
            return if (conv.canRespondToApproval) needsYourOk else waitingOnComputer
        }
        val last = conv?.preview?.trim().orEmpty()
        if (last.isNotEmpty()) return last
        return String.format(locale, sayHiFormat, bot.name)
    }

    val updatedAt: Instant
        get() = conversation?.updatedAt ?: bot.updatedAt
}

/** Semantic tone for a Bot status chip. */
enum class AidenBotStatusTone { NEUTRAL, ACCENT, WARNING, SUCCESS, DANGER }

/**
 * The chip on a Bot's row. Revision 71 (`bot:last-active`) gives Done and Failed; an older host
 * sends neither, and its quiet Bots rest as Idle.
 */
enum class AidenBotTileStatus(
    @param:StringRes val labelRes: Int,
    val label: String,
    val tone: AidenBotStatusTone
) {
    WORKING(R.string.bots_status_working, "Working", AidenBotStatusTone.ACCENT),
    NEEDS_YOU(R.string.bots_status_needs_you, "Needs you", AidenBotStatusTone.WARNING),
    PAUSED(R.string.bots_status_paused, "Paused", AidenBotStatusTone.NEUTRAL),
    DONE(R.string.bots_status_done, "Done", AidenBotStatusTone.SUCCESS),
    FAILED(R.string.bots_status_failed, "Failed", AidenBotStatusTone.DANGER),
    IDLE(R.string.bots_status_idle, "Idle", AidenBotStatusTone.NEUTRAL)
}

/** How long a clean finish reads as Done before the row rests as Idle. */
const val AIDEN_BOT_DONE_WINDOW_MILLIS: Long = 24 * 60 * 60 * 1_000L

/**
 * The status as of [now]: a paused Bot stays paused; a wait on the person comes before a running
 * turn; a quiet Bot whose last turn failed says Failed; one active in the last day whose last turn
 * did not fail or get stopped says Done. Everything else rests as Idle.
 */
fun AidenBotHomeRow.tileStatus(now: Instant = Instant.now()): AidenBotTileStatus {
    if (bot.paused || bot.sessionState == AidenBotSessionState.PAUSED) return AidenBotTileStatus.PAUSED
    if (bot.needsYou || bot.sessionState == AidenBotSessionState.NEEDS_MODEL ||
        conversation?.activityState == AidenBotConversationActivityState.WAITING_FOR_APPROVAL
    ) return AidenBotTileStatus.NEEDS_YOU
    if (isWorking) return AidenBotTileStatus.WORKING
    if (bot.sessionState == AidenBotSessionState.INTERRUPTED || bot.sessionState == AidenBotSessionState.UNAVAILABLE) {
        return AidenBotTileStatus.IDLE
    }
    if (bot.lastTurnEnd == AidenBotLastTurnEnd.FAILED) return AidenBotTileStatus.FAILED
    // A stopped turn, or an ending this client doesn't know, is no Done.
    if (bot.lastTurnEnd != null) return AidenBotTileStatus.IDLE
    val lastActive = bot.lastActiveAt ?: return AidenBotTileStatus.IDLE
    val age = Duration.between(lastActive, now).toMillis()
    return if (age >= -60_000L && age < AIDEN_BOT_DONE_WINDOW_MILLIS) AidenBotTileStatus.DONE else AidenBotTileStatus.IDLE
}

/** The quiet recency line beside a status chip: "Done · 12m ago", "Active 4m ago", "Failed". */
fun aidenBotStatusSummary(
    row: AidenBotHomeRow,
    now: Instant = Instant.now(),
    doneWord: String = "Done",
    doneAgoFormat: String = "Done · %1\$s",
    failedWord: String = "Failed",
    workingWord: String = "Working",
    needsYouWord: String = "Needs you",
    pausedWord: String = "Paused",
    activeAgoFormat: String = "Active %1\$s",
    justNow: String = "just now",
    minutesAgoFormat: String = "%1\$dm ago",
    hoursAgoFormat: String = "%1\$dh ago",
    daysAgoFormat: String = "%1\$dd ago"
): String? {
    val status = row.tileStatus(now)
    val lastActive = row.bot.lastActiveAt
    fun ago(): String? = lastActive?.let {
        aidenBotRelativeAgo(it, now, justNow, minutesAgoFormat, hoursAgoFormat, daysAgoFormat)
    }
    fun formatted(format: String, value: String): String = String.format(Locale.getDefault(), format, value)
    return when (status) {
        AidenBotTileStatus.DONE -> ago()?.let { formatted(doneAgoFormat, it) } ?: doneWord
        AidenBotTileStatus.FAILED -> failedWord
        AidenBotTileStatus.WORKING -> workingWord
        AidenBotTileStatus.NEEDS_YOU -> needsYouWord
        AidenBotTileStatus.PAUSED -> pausedWord
        AidenBotTileStatus.IDLE -> ago()?.let { formatted(activeAgoFormat, it) }
    }
}

internal data class AidenBotStatusChipColors(
    val fill: Color,
    val ink: Color
)

internal fun aidenBotStatusChipColors(
    palette: AidenPalette,
    tone: AidenBotStatusTone
): AidenBotStatusChipColors {
    val toneColor: Color = when (tone) {
        AidenBotStatusTone.NEUTRAL -> palette.secondary
        AidenBotStatusTone.ACCENT -> palette.accent
        AidenBotStatusTone.WARNING -> palette.warning
        AidenBotStatusTone.SUCCESS -> palette.success
        AidenBotStatusTone.DANGER -> palette.danger
    }
    val fill = if (tone == AidenBotStatusTone.NEUTRAL) palette.sidebar else toneColor.copy(alpha = .12f)
    val grounds = if (tone == AidenBotStatusTone.NEUTRAL) {
        listOf(fill)
    } else {
        listOf(fill.compositeOver(palette.canvas), fill.compositeOver(palette.raised))
    }
    val ink: Color = when (tone) {
        AidenBotStatusTone.NEUTRAL -> palette.foreground
        AidenBotStatusTone.ACCENT -> aidenReadableInk(palette.accentText, toward = palette.foreground, on = grounds)
        AidenBotStatusTone.WARNING -> aidenReadableInk(palette.warningText, toward = palette.foreground, on = grounds)
        AidenBotStatusTone.SUCCESS -> aidenReadableInk(palette.successText, toward = palette.foreground, on = grounds)
        AidenBotStatusTone.DANGER -> aidenReadableInk(palette.dangerText, toward = palette.foreground, on = grounds)
    }
    return AidenBotStatusChipColors(fill = fill, ink = ink)
}

/** The soft capsule saying what a Bot is doing. */
@Composable
fun AidenBotStatusChip(status: AidenBotTileStatus, modifier: Modifier = Modifier) {
    val palette = AidenTheme.palette
    val colors = aidenBotStatusChipColors(palette, status.tone)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        modifier = modifier.background(colors.fill, RoundedCornerShape(50)).padding(horizontal = 8.dp, vertical = 3.dp)
    ) {
        when (status) {
            AidenBotTileStatus.DONE -> Icon(Icons.Default.Check, contentDescription = null, tint = colors.ink, modifier = Modifier.size(12.dp))
            AidenBotTileStatus.FAILED -> Icon(Icons.Default.Warning, contentDescription = null, tint = colors.ink, modifier = Modifier.size(12.dp))
            AidenBotTileStatus.PAUSED -> Icon(Icons.Default.Pause, contentDescription = null, tint = colors.ink, modifier = Modifier.size(12.dp))
            else -> Unit
        }
        Text(
            text = stringResource(status.labelRes),
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.SemiBold,
            color = colors.ink,
            maxLines = 1
        )
    }
}

/**
 * Bots newest first, filtered by [query] against the name, subtitle, last message and
 * any Bots the Mac matched remotely.
 */
fun aidenBotHomeRows(
    bots: List<AidenBotSummary>,
    conversations: List<AidenBotConversationItem>,
    query: String,
    remoteMatchBotIds: Set<String> = emptySet()
): List<AidenBotHomeRow> {
    val byBot = aidenCanonicalBotConversations(conversations).associateBy { it.botId }
    val needle = query.trim()
    return bots
        .map { AidenBotHomeRow(it, byBot[it.id]) }
        .filter { row ->
            needle.isEmpty() ||
                row.bot.name.contains(needle, ignoreCase = true) ||
                row.bot.purpose.contains(needle, ignoreCase = true) ||
                row.conversation?.preview?.contains(needle, ignoreCase = true) == true ||
                remoteMatchBotIds.contains(row.bot.id)
        }
        .sortedWith(compareByDescending<AidenBotHomeRow> { it.updatedAt }.thenBy { it.bot.name.lowercase() })
}

/** Friendly row time: a clock time today, "Yesterday", a weekday this week, otherwise a date. */
fun aidenBotRowTime(
    instant: Instant,
    now: Instant = Instant.now(),
    zone: ZoneId = ZoneId.systemDefault(),
    locale: Locale = Locale.getDefault(),
    yesterday: String = "Yesterday"
): String {
    val day = instant.atZone(zone).toLocalDate()
    val today = now.atZone(zone).toLocalDate()
    val daysAgo = ChronoUnit.DAYS.between(day, today)
    val pattern = when {
        daysAgo <= 0L -> "h:mm a"
        daysAgo == 1L -> return yesterday
        daysAgo < 7L -> "EEEE"
        day.year == today.year -> "MMM d"
        else -> "MMM d, yyyy"
    }
    return DateTimeFormatter.ofPattern(pattern, locale).withZone(zone).format(instant)
}

@Composable
private fun AidenBotSkeletonBlock(width: Dp?, height: Dp, shape: Shape, reduceMotion: Boolean) {
    val palette = AidenTheme.palette
    val brush = if (!reduceMotion) {
        val shimmer by rememberInfiniteTransition(label = "bot_home_shimmer").animateFloat(
            initialValue = -300f,
            targetValue = 600f,
            animationSpec = infiniteRepeatable(tween(1500, easing = LinearEasing), RepeatMode.Restart),
            label = "bot_home_shimmer_x"
        )
        Brush.linearGradient(
            colors = listOf(palette.raised, palette.foreground.copy(alpha = 0.12f), palette.raised),
            start = androidx.compose.ui.geometry.Offset(shimmer, 0f),
            end = androidx.compose.ui.geometry.Offset(shimmer + 200f, 0f)
        )
    } else {
        SolidColor(palette.raised)
    }
    Box(
        Modifier
            .then(if (width != null) Modifier.width(width) else Modifier.fillMaxWidth())
            .height(height)
            .clip(shape)
            .background(brush)
    )
}

@Composable
private fun AidenBotHomeSkeleton(reduceMotion: Boolean) {
    Column(Modifier.fillMaxWidth().padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(18.dp)) {
        repeat(4) { index ->
            Row(
                Modifier.fillMaxWidth().padding(horizontal = AidenUi.ScreenGutter),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(14.dp)
            ) {
                AidenBotSkeletonBlock(52.dp, 52.dp, CircleShape, reduceMotion)
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    AidenBotSkeletonBlock(if (index % 2 == 0) 120.dp else 96.dp, 15.dp, MaterialTheme.shapes.small, reduceMotion)
                    AidenBotSkeletonBlock(null, 12.dp, MaterialTheme.shapes.small, reduceMotion)
                }
            }
        }
    }
}

@Composable
fun AidenBotsHomeScreen(
    coordinator: AidenRemoteCoordinator,
    viewModel: AidenBotsViewModel,
    onNavigateToChat: (String) -> Unit,
    onNavigateToBotProfile: (String) -> Unit,
    onNavigateToCreateBot: () -> Unit,
    modifier: Modifier = Modifier,
    onNavigateToBotChat: (String) -> Unit = {},
    botDeleter: AidenBotDeleter? = null,
    onNavigateToBotMemory: (String) -> Unit = onNavigateToBotProfile
) {
    // One battery-saver receiver for every glancing face on the page.
    AidenPowerSaveScope {
        AidenBotsHomeContent(
            coordinator, viewModel, onNavigateToChat, onNavigateToBotProfile, onNavigateToCreateBot,
            modifier, onNavigateToBotChat, botDeleter, onNavigateToBotMemory
        )
    }
}

@Composable
private fun AidenBotsHomeContent(
    coordinator: AidenRemoteCoordinator,
    viewModel: AidenBotsViewModel,
    onNavigateToChat: (String) -> Unit,
    onNavigateToBotProfile: (String) -> Unit,
    onNavigateToCreateBot: () -> Unit,
    modifier: Modifier,
    onNavigateToBotChat: (String) -> Unit,
    botDeleter: AidenBotDeleter?,
    onNavigateToBotMemory: (String) -> Unit
) {
    val palette = AidenTheme.palette
    val resources = LocalResources.current
    val reduceMotion = aidenReduceMotion()
    val scope = rememberCoroutineScope()
    var now by remember { mutableStateOf(Instant.now()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            now = Instant.now()
        }
    }
    val client by coordinator.client.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()

    val botList by viewModel.botList.collectAsStateWithLifecycle()
    val conversations by viewModel.conversations.collectAsStateWithLifecycle()
    val searchQuery by viewModel.searchQuery.collectAsStateWithLifecycle()
    val remoteSearchResults by viewModel.remoteSearchResults.collectAsStateWithLifecycle()
    val errorMessage by viewModel.errorMessage.collectAsStateWithLifecycle()

    var pendingDelete by remember { mutableStateOf<AidenBotSummary?>(null) }
    var isDeleting by remember { mutableStateOf(false) }
    var deleteError by remember { mutableStateOf<String?>(null) }
    val canDelete = aidenBotDeleteAvailable(serverInfo, botDeleter)
    val canOpenMemory = serverInfo?.supportsBotMemory == true
    // A row's Advanced opens the same sheet as the chat's ••• → Advanced.
    var advancedBot by remember { mutableStateOf<AidenBotDetail?>(null) }
    // The client the sheet was opened with; it keeps saving to the Mac the Bot came from.
    var advancedClient by remember { mutableStateOf<AidenRemoteClient?>(null) }
    var openingAdvanced by remember { mutableStateOf(false) }
    fun openAdvanced(botId: String) {
        // Opens at once from the cached Bot, connected or not (R15); a Bot never seen here is read first.
        coordinator.botCache.getBotDetail(botId)?.let { cached ->
            advancedClient = client
            advancedBot = cached
            return
        }
        val cl = client ?: run {
            coordinator.presentError(resources.getString(R.string.bot_session_unreachable))
            return
        }
        if (openingAdvanced) return
        openingAdvanced = true
        scope.launch {
            // The pairing this read belongs to; a removed or switched pairing never gets it back.
            val requestInstance = coordinator.activeInstanceId
            try {
                val detail = cl.bot(botId)
                if (!coordinator.holdsReadAuthority(cl, requestInstance)) return@launch
                coordinator.botCache.putBotDetail(detail)
                advancedClient = cl
                advancedBot = detail
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                if (coordinator.holdsReadAuthority(cl, requestInstance)) {
                    // Offline: Advanced still opens from the cached Bot, so Chat activity stays reachable.
                    val cached = coordinator.botCache.getBotDetail(botId)
                    if (cached != null) {
                        advancedClient = cl
                        advancedBot = cached
                    } else {
                        coordinator.presentError(resources.getString(R.string.bot_session_unreachable))
                    }
                }
            } finally {
                openingAdvanced = false
            }
        }
    }
    // The sheet belongs to the pairing it was opened in; a switched or revoked client closes it.
    // Opened before the Mac connected, it takes the pairing's first client.
    LaunchedEffect(client) {
        if (advancedBot != null && advancedClient == null && client != null) {
            advancedClient = client
        } else if (advancedClient != null && advancedClient !== client) {
            advancedBot = null
            advancedClient = null
        }
    }

    // Revision 27: finished Bot routine runs become local notifications on each refresh.
    val context = LocalContext.current
    val routineNotifier = remember { AidenScheduledRunNotifier(context.applicationContext) }
    LaunchedEffect(client, connectionState, serverInfo) {
        if (client != null && connectionState == AidenConnectionState.CONNECTED) {
            viewModel.loadBots()
            routineNotifier.deliverBotRoutines(coordinator)
        }
    }
    // Coming back to the app rereads stale Bots underneath what is already shown.
    LifecycleEventEffect(Lifecycle.Event.ON_START) {
        viewModel.revalidate()
        scope.launch { routineNotifier.deliverBotRoutines(coordinator) }
    }

    val allBots = botList?.bots.orEmpty()
    val rows = remember(allBots, conversations, searchQuery, remoteSearchResults) {
        aidenBotHomeRows(allBots, conversations, searchQuery, remoteSearchResults.map { it.botId }.toSet())
    }
    val contentState = aidenBotsHomeContentState(
        hasSnapshot = botList != null,
        totalBotCount = allBots.size,
        hasQuery = searchQuery.isNotBlank(),
        filteredBotCount = rows.size,
        hasError = errorMessage != null,
        isOffline = connectionState == AidenConnectionState.OFFLINE
    )

    val presets by viewModel.presets.collectAsStateWithLifecycle()
    val presetNotice by viewModel.presetNotice.collectAsStateWithLifecycle()
    var startingPresetId by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(client, connectionState, serverInfo) {
        if (client != null && connectionState == AidenConnectionState.CONNECTED) viewModel.loadPresets()
    }

    // New Bot closes at once (R15): the Bot shows here on its way, and its chat opens once the
    // Mac made it while this list is on screen. A failure offers Try again with the same answers.
    val createFlow = remember(client) { coordinator.botCreateFlow() }
    val createHost = remember(client) { coordinator.botSaveHost() }
    val creating by createFlow.pending.collectAsStateWithLifecycle()
    val createFailure by createFlow.failure.collectAsStateWithLifecycle()
    // A New Bot an earlier launch left on its way comes back here, with Try again.
    LaunchedEffect(createFlow) { createFlow.restore() }

    fun openChat(bot: AidenBotSummary) {
        if (coordinator.supportsBotDurableSession(serverInfo)) {
            onNavigateToBotChat(bot.id)
            return
        }
        scope.launch {
            val existing = aidenCanonicalBotConversations(conversations).firstOrNull { it.botId == bot.id }
            if (existing != null) {
                onNavigateToChat(existing.chatId)
                return@launch
            }
            val cl = client ?: return@launch
            try {
                val created = cl.createBotChat(bot.id)
                onNavigateToChat(created.id)
                viewModel.loadBots(force = true)
            } catch (_: Exception) {
                onNavigateToBotProfile(bot.id)
            }
        }
    }

    // The Mac's list already shows a Bot that may have been made: nothing is left to try again.
    LaunchedEffect(createFailure, allBots) {
        val failed = createFailure ?: return@LaunchedEffect
        if (aidenBotCreateWasTaken(failed, allBots)) createFlow.settleTaken()
    }

    val currentOpenChat by rememberUpdatedState(::openChat)
    LaunchedEffect(createFlow) {
        createFlow.created.collect { made -> currentOpenChat(made.summary()) }
    }

    LazyColumn(
        modifier = modifier.fillMaxSize().background(palette.canvas).aidenReadableWidth(),
        contentPadding = PaddingValues(bottom = 24.dp)
    ) {
        if (contentState != AidenBotsHomeContentState.EMPTY && contentState != AidenBotsHomeContentState.LOADING) {
            item(key = "search") {
                AidenBotSearchField(
                    query = searchQuery,
                    onQueryChange = viewModel::updateSearchQuery,
                    modifier = Modifier.padding(horizontal = AidenUi.ScreenGutter, vertical = 8.dp)
                )
            }
        }
        if (connectionState != AidenConnectionState.CONNECTED && botList != null) {
            item(key = "offline") {
                Surface(
                    color = palette.raised,
                    shape = MaterialTheme.shapes.medium,
                    modifier = Modifier.fillMaxWidth().padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp)) {
                        Icon(Icons.Default.WifiOff, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(8.dp))
                        Text(stringResource(R.string.bots_offline), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                    }
                }
            }
        }
        creating?.let { pending ->
            item(key = "creating") { AidenBotPendingCreateRow(pending.name, reduceMotion) }
        }
        item(key = "bot-messaging") { AidenBotMessagingGlobalControl(coordinator) }
        when (contentState) {
            AidenBotsHomeContentState.LOADING -> item(key = "loading") { AidenBotHomeSkeleton(reduceMotion) }
            AidenBotsHomeContentState.ERROR -> item(key = "error") {
                AidenEmptyState(
                    icon = Icons.Default.WifiOff,
                    title = stringResource(R.string.bots_load_failed_title),
                    body = stringResource(R.string.bots_load_failed_body),
                    modifier = Modifier.padding(top = 36.dp),
                    action = { AidenPrimaryButton(text = stringResource(R.string.action_try_again), onClick = { viewModel.loadBots(force = true) }) }
                )
            }
            // The first Bot on its way is the list for now.
            AidenBotsHomeContentState.EMPTY -> if (creating == null) item(key = "empty") {
                val connected = connectionState == AidenConnectionState.CONNECTED
                if (connected && presets.isNotEmpty()) {
                    AidenMeetYourFirstBot(
                        presets = presets,
                        startingPresetId = startingPresetId,
                        notice = presetNotice,
                        onStartChat = { preset ->
                            if (startingPresetId != null) return@AidenMeetYourFirstBot
                            startingPresetId = preset.id
                            scope.launch {
                                val botId = viewModel.startPreset(preset)
                                startingPresetId = null
                                if (botId != null) onNavigateToBotChat(botId)
                            }
                        },
                        onCreateMyOwn = onNavigateToCreateBot,
                        modifier = Modifier.padding(top = 12.dp)
                    )
                    return@item
                }
                AidenEmptyState(
                    painter = painterResource(AidenNavIcon.BOTS.outlinedRes),
                    title = if (connected) stringResource(R.string.bots_empty_title) else stringResource(R.string.bots_empty_offline_title),
                    body = if (connected) stringResource(R.string.bots_empty_body)
                    else stringResource(R.string.bots_empty_offline_body),
                    modifier = Modifier.padding(top = 36.dp),
                    action = if (connected) {
                        { AidenPrimaryButton(text = stringResource(R.string.bots_new), onClick = onNavigateToCreateBot) }
                    } else null
                )
            }
            AidenBotsHomeContentState.NO_RESULTS -> item(key = "no-results") {
                Column(
                    Modifier.fillMaxWidth().padding(top = 54.dp),
                    horizontalAlignment = Alignment.CenterHorizontally
                ) {
                    Icon(Icons.Default.SearchOff, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(40.dp))
                    Spacer(Modifier.height(12.dp))
                    Text(stringResource(R.string.bots_no_results, searchQuery.trim()), style = MaterialTheme.typography.titleMedium, color = palette.secondary)
                }
            }
            AidenBotsHomeContentState.CONTENT -> items(rows, key = { it.bot.id }) { row ->
                AidenBotHomeRowView(
                    row = row,
                    now = now,
                    coordinator = coordinator,
                    canDelete = canDelete,
                    onOpen = { openChat(row.bot) },
                    onOpenProfile = { onNavigateToBotProfile(row.bot.id) },
                    onOpenMemory = if (canOpenMemory) ({ onNavigateToBotMemory(row.bot.id) }) else null,
                    onOpenAdvanced = { openAdvanced(row.bot.id) },
                    onDelete = { pendingDelete = row.bot }
                )
            }
        }
    }

    advancedBot?.let { bot ->
        AidenBotAdvancedSheet(
            messagingCoordinator = coordinator,
            bot = bot,
            client = advancedClient,
            onDismiss = {
                advancedBot = null
                advancedClient = null
            },
            // Save applies at once (R15); the list rereads when the Mac answers.
            onSaved = {
                advancedBot = null
                advancedClient = null
            },
            saveHost = remember(advancedClient) { coordinator.botSaveHost() },
            onSaveSettled = { viewModel.loadBots(force = true) },
            onSaveFailed = coordinator::presentError,
            chatActivityAvailable = aidenBotShowsChatActivity(
                serverInfo,
                hasBaseline = true,
                cachedSupport = coordinator.cachedBotActivitySupported,
                offersBotUx = coordinator.installationStore.activeInstallation?.offersBotUx == true
            ),
            chatActivityHost = remember(advancedClient) { coordinator.botChatActivityHost() }
        )
    }

    pendingDelete?.let { bot ->
        AidenBotDeleteDialog(
            name = bot.name,
            isDeleting = isDeleting,
            onDismiss = { pendingDelete = null },
            onConfirm = {
                val deleter = botDeleter ?: return@AidenBotDeleteDialog
                scope.launch {
                    isDeleting = true
                    deleteError = viewModel.deleteBot(bot.id, deleter)
                    isDeleting = false
                    pendingDelete = null
                }
            }
        )
    }
    createFailure?.let { failure ->
        AlertDialog(
            onDismissRequest = createFlow::dismissFailure,
            title = { Text(stringResource(R.string.bot_create_failed_title)) },
            text = { Text(stringResource(failure.message)) },
            confirmButton = {
                TextButton(onClick = {
                    // An earlier launch's create goes out again as it was; otherwise New Bot reopens
                    // with the answers. A flow whose pairing is no longer in use does neither.
                    val again = createFlow.retry()
                    when {
                        again != null -> createHost.launch { createFlow.send(again) }
                        createFlow.reopening() != null -> onNavigateToCreateBot()
                    }
                }) { Text(stringResource(R.string.action_try_again), color = palette.accent) }
            },
            dismissButton = {
                TextButton(onClick = createFlow::dismissFailure) { Text(stringResource(R.string.action_ok), color = palette.accent) }
            },
            containerColor = palette.raised
        )
    }
    deleteError?.let { message ->
        AlertDialog(
            onDismissRequest = { deleteError = null },
            text = { Text(message) },
            confirmButton = { TextButton(onClick = { deleteError = null }) { Text(stringResource(R.string.action_ok), color = palette.accent) } },
            containerColor = palette.raised
        )
    }
}

/** A Bot on its way to the Mac (R15): its name at once, a placeholder face, and "Creating…". */
@Composable
private fun AidenBotPendingCreateRow(name: String, reduceMotion: Boolean) {
    val palette = AidenTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 20.dp, vertical = 12.dp)
            .semantics(mergeDescendants = true) {}
    ) {
        AidenBotSkeletonBlock(52.dp, 52.dp, CircleShape, reduceMotion)
        Spacer(Modifier.width(14.dp))
        Column(Modifier.weight(1f)) {
            Text(
                text = name,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            Spacer(Modifier.height(3.dp))
            Text(
                text = stringResource(R.string.bot_editor_creating),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary,
                maxLines = 1
            )
        }
    }
}

@Composable
private fun AidenBotSearchField(query: String, onQueryChange: (String) -> Unit, modifier: Modifier = Modifier) {
    val palette = AidenTheme.palette
    val searchLabel = stringResource(R.string.bots_search_placeholder)
    Surface(
        shape = MaterialTheme.shapes.extraLarge,
        color = palette.raised,
        modifier = modifier.fillMaxWidth().height(44.dp)
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(horizontal = 14.dp)) {
            Icon(Icons.Default.Search, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(18.dp))
            Spacer(Modifier.width(8.dp))
            Box(Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
                if (query.isEmpty()) {
                    Text(searchLabel, style = MaterialTheme.typography.bodyMedium, color = palette.secondary)
                }
                BasicTextField(
                    value = query,
                    onValueChange = onQueryChange,
                    singleLine = true,
                    textStyle = MaterialTheme.typography.bodyMedium.copy(color = palette.foreground),
                    cursorBrush = SolidColor(palette.accent),
                    modifier = Modifier.fillMaxWidth().semantics { contentDescription = searchLabel }
                )
            }
            if (query.isNotEmpty()) {
                IconButton(onClick = { onQueryChange("") }, modifier = Modifier.size(AidenUi.MinimumTouchTarget)) {
                    Icon(Icons.Default.Close, contentDescription = stringResource(R.string.action_clear_search), tint = palette.secondary, modifier = Modifier.size(16.dp))
                }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AidenBotHomeRowView(
    row: AidenBotHomeRow,
    now: Instant,
    coordinator: AidenRemoteCoordinator,
    canDelete: Boolean,
    onOpen: () -> Unit,
    onOpenProfile: () -> Unit,
    onOpenMemory: (() -> Unit)?,
    onOpenAdvanced: () -> Unit,
    onDelete: () -> Unit
) {
    val palette = AidenTheme.palette
    var menuOpen by remember { mutableStateOf(false) }
    val workingLabel = stringResource(R.string.bots_status_working)
    val rowStatus = row.tileStatus(now)
    val statusSummary = aidenBotStatusSummary(
        row = row,
        now = now,
        doneWord = stringResource(R.string.bots_status_done),
        doneAgoFormat = stringResource(R.string.bots_status_done_ago),
        failedWord = stringResource(R.string.bots_status_failed),
        workingWord = stringResource(R.string.bots_status_working),
        needsYouWord = stringResource(R.string.bots_status_needs_you),
        pausedWord = stringResource(R.string.bots_status_paused),
        activeAgoFormat = stringResource(R.string.bots_status_active_ago),
        justNow = stringResource(R.string.bots_age_just_now),
        minutesAgoFormat = stringResource(R.string.bots_age_minutes),
        hoursAgoFormat = stringResource(R.string.bots_age_hours),
        daysAgoFormat = stringResource(R.string.bots_age_days)
    ) ?: aidenBotRowTime(row.updatedAt, now = now, yesterday = stringResource(R.string.bots_row_yesterday))
    val previewText = row.previewText(
        needsYourOk = stringResource(R.string.bots_preview_needs_your_ok),
        waitingOnComputer = stringResource(R.string.bots_preview_waiting_on_computer),
        sayHiFormat = stringResource(R.string.bots_preview_say_hi)
    )
    Box {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp)
                .clip(MaterialTheme.shapes.large)
                .combinedClickable(
                    role = Role.Button,
                    onClickLabel = stringResource(R.string.bots_row_open_chat),
                    onLongClickLabel = stringResource(R.string.action_more_options),
                    onClick = onOpen,
                    onLongClick = { menuOpen = true }
                )
                .padding(horizontal = 12.dp, vertical = 12.dp)
        ) {
            // A working Bot's sprite shows what it does (a photo wears the badge); the row says "Working".
            Box(Modifier.semantics { if (row.isWorking) stateDescription = workingLabel }) {
                AidenBotCanonicalAvatarView(
                    coordinator = coordinator,
                    botId = row.bot.id,
                    avatar = row.bot.avatar,
                    name = row.bot.name,
                    size = 52.dp,
                    state = rememberAidenBotAvatarState(row.bot.id, aidenBotHomeAvatarTarget(row))
                )
            }
            Spacer(Modifier.width(14.dp))
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.weight(1f)) {
                        Text(
                            text = row.bot.name,
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.foreground,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false)
                        )
                        if (row.bot.purpose.isNotBlank()) {
                            Spacer(Modifier.width(8.dp))
                            Surface(
                                color = MaterialTheme.colorScheme.surfaceContainerHigh,
                                shape = MaterialTheme.shapes.small,
                                modifier = Modifier.weight(1f, fill = false)
                            ) {
                                Text(
                                    text = row.bot.purpose,
                                    style = MaterialTheme.typography.labelMedium,
                                    color = palette.secondary,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp)
                                )
                            }
                        }
                    }
                    Spacer(Modifier.width(8.dp))
                    Column(
                        horizontalAlignment = Alignment.End,
                        verticalArrangement = Arrangement.spacedBy(3.dp)
                    ) {
                        AidenBotStatusChip(rowStatus)
                        Text(
                            text = statusSummary,
                            style = MaterialTheme.typography.labelSmall,
                            color = palette.secondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }
                Spacer(Modifier.height(3.dp))
                Text(
                    text = previewText,
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
        DropdownMenu(
            expanded = menuOpen,
            onDismissRequest = { menuOpen = false },
            containerColor = palette.raised
        ) {
            DropdownMenuItem(
                text = { Text(stringResource(R.string.bot_menu_profile)) },
                leadingIcon = { Icon(Icons.Default.Person, contentDescription = null) },
                onClick = {
                    menuOpen = false
                    onOpenProfile()
                }
            )
            if (onOpenMemory != null) {
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.bot_menu_memory)) },
                    leadingIcon = { Icon(Icons.Default.SdStorage, contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        onOpenMemory()
                    }
                )
            }
            DropdownMenuItem(
                text = { Text(stringResource(R.string.bot_menu_advanced)) },
                leadingIcon = { Icon(Icons.Default.Tune, contentDescription = null) },
                onClick = {
                    menuOpen = false
                    onOpenAdvanced()
                }
            )
            if (canDelete) {
                HorizontalDivider()
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.action_delete), color = aidenBotErrorTextColor()) },
                    leadingIcon = { Icon(Icons.Default.Delete, contentDescription = null, tint = palette.danger) },
                    onClick = {
                        menuOpen = false
                        onDelete()
                    }
                )
            }
        }
    }
}
