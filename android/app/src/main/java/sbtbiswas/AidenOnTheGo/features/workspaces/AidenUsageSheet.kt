package sbtbiswas.AidenOnTheGo.features.workspaces

import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.CornerSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.hideFromAccessibility
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostRegistry
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairingIdentity
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.remote.pairing
import sbtbiswas.AidenOnTheGo.features.shared.AidenProviderIcon
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedMachineFilter
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotCache
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.ui.theme.AidenButtonDefaults
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.text.NumberFormat
import java.time.Instant
import java.time.LocalDate
import java.time.YearMonth
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeParseException
import java.util.Currency
import java.util.Locale
import kotlin.math.sqrt

data class AidenUsageHeatmapDay(val date: String, val tokens: Int)

fun aidenUsageRatio(value: Int, total: Int): Double =
    if (total <= 0) 0.0 else (value.toDouble() / total.toDouble()).coerceIn(0.0, 1.0)

fun aidenUsageHeatmapDays(summary: AidenUsageSummary): List<AidenUsageHeatmapDay> {
    val totalsByDate = summary.days.associate { it.date to it.tokens.total }
    return try {
        val start = LocalDate.parse(summary.startDate)
        val end = LocalDate.parse(summary.endDate)
        if (start.isAfter(end)) throw DateTimeParseException("reversed range", summary.startDate, 0)
        generateSequence(start) { day -> day.plusDays(1).takeIf { !it.isAfter(end) } }
            .take(366)
            .map { day ->
                val key = day.toString()
                AidenUsageHeatmapDay(key, totalsByDate[key] ?: 0)
            }
            .toList()
    } catch (_: DateTimeParseException) {
        summary.days.map { AidenUsageHeatmapDay(it.date, it.tokens.total) }
    }
}

fun aidenUsageDateRangeText(
    summary: AidenUsageSummary,
    locale: Locale = Locale.getDefault(),
    fallback: String = "Last 30 days"
): String {
    return try {
        val formatter = DateTimeFormatter.ofPattern("MMM d", locale)
        "${LocalDate.parse(summary.startDate).format(formatter)}–${LocalDate.parse(summary.endDate).format(formatter)}"
    } catch (_: DateTimeParseException) {
        fallback
    }
}

enum class AidenUsageTokenKind(@param:StringRes val label: Int) {
    INPUT(R.string.usage_token_input),
    OUTPUT(R.string.usage_token_output),
    REASONING(R.string.usage_token_reasoning),
    CACHE_READ(R.string.usage_token_cache_read)
}

fun aidenUsageTokenCount(tokens: AidenUsageTokens, kind: AidenUsageTokenKind): Int = when (kind) {
    AidenUsageTokenKind.INPUT -> tokens.input
    AidenUsageTokenKind.OUTPUT -> tokens.output
    AidenUsageTokenKind.REASONING -> tokens.reasoning
    AidenUsageTokenKind.CACHE_READ -> tokens.cacheRead
}

data class AidenUsageTokenSegment(val kind: AidenUsageTokenKind, val tokens: Int, val fraction: Float)

/**
 * Segments of the proportional token bar, in legend order. Kinds with no tokens are
 * omitted, and the remaining fractions share the whole bar.
 */
fun aidenUsageTokenSegments(tokens: AidenUsageTokens): List<AidenUsageTokenSegment> {
    val counts = AidenUsageTokenKind.entries
        .map { kind -> kind to aidenUsageTokenCount(tokens, kind) }
        .filter { (_, count) -> count > 0 }
    val sum = counts.sumOf { (_, count) -> count.toLong() }
    if (sum <= 0L) return emptyList()
    return counts.map { (kind, count) ->
        AidenUsageTokenSegment(kind, count, (count.toDouble() / sum.toDouble()).toFloat())
    }
}

/** Tapping the selected day clears the inspection; tapping any other day selects it. */
fun aidenUsageToggleSelectedDay(selectedDate: String?, tappedDate: String): String? =
    if (selectedDate == tappedDate) null else tappedDate

/** Daily-totals pill text: the inspected day and its tokens, or the default range label. */
fun aidenUsageDayInspectionLabel(
    day: AidenUsageHeatmapDay?,
    locale: Locale = Locale.getDefault(),
    emptyLabel: String = "Last 30 days",
    oneToken: String = "token",
    manyTokens: String = "tokens"
): String {
    if (day == null) return emptyLabel
    val date = try {
        LocalDate.parse(day.date).format(DateTimeFormatter.ofPattern("MMM d", locale))
    } catch (_: DateTimeParseException) {
        day.date
    }
    val count = NumberFormat.getIntegerInstance(locale).format(day.tokens)
    return "$date · $count ${if (day.tokens == 1) oneToken else manyTokens}"
}

/** The span encoded in a summary: a `range=month` response is shown as this month, else 30 days. */
fun aidenUsageWindowForSummary(summary: AidenUsageSummary): AidenUsageWindow =
    if (summary.range == AidenUsageWindow.MONTH.range) AidenUsageWindow.MONTH else AidenUsageWindow.LAST_30_DAYS

/** Restricts multi-computer Usage readings and spend to one computer or all of them. */
fun aidenUsageFilterReadings(
    readings: List<AidenUsageHostReading>,
    filter: AidenUnifiedMachineFilter
): List<AidenUsageHostReading> = readings.filter { filter.matches(it.instanceId) }

fun aidenUsageFilterBotMachineSpends(
    spends: List<AidenUsageBotMachineSpend>,
    filter: AidenUnifiedMachineFilter
): List<AidenUsageBotMachineSpend> = spends.filter { filter.matches(it.instanceId) }

/** Paired computers that are offline and therefore left out of the aggregate. */
fun aidenUsageOfflineExcluded(readings: List<AidenUsageHostReading>): List<AidenUsageHostReading> =
    readings.filter { it.phase == AidenUsageHostPhase.OFFLINE && !it.isCounted }

/**
 * Retains the last saved summary for offline, failed, loading, and answered hosts as long as it
 * matches [window] (and the current calendar month when [window] is [AidenUsageWindow.MONTH]).
 * Hosts that do not share usage never retain figures.
 */
fun aidenUsageRetainedSummary(
    summary: AidenUsageSummary?,
    phase: AidenUsageHostPhase,
    window: AidenUsageWindow,
    now: Instant = Instant.now()
): AidenUsageSummary? {
    if (phase == AidenUsageHostPhase.NOT_SHARED || summary == null) return null
    if (summary.range != window.range) return null
    if (window == AidenUsageWindow.MONTH && !aidenUsageSummaryIsCurrentMonth(summary, now)) return null
    return summary
}

/** Whether a hosted cost dollar figure should be displayed (hides `$0.00`, i.e. `< 0.005`). */
fun aidenUsageShouldShowCostUsd(hostedCostUsd: Double): Boolean = hostedCostUsd >= 0.005

/** Merges each connected computer's provider catalog once per provider id, keeping host order. */
internal fun aidenUsageMergeProviders(hostCatalogs: List<List<AidenProvider>>): List<AidenProvider> {
    val merged = LinkedHashMap<String, AidenProvider>()
    for (catalog in hostCatalogs) {
        for (provider in catalog) {
            if (provider.id !in merged) merged[provider.id] = provider
        }
    }
    return merged.values.toList()
}

/** Mirrors the snapshot AidenUsageBotSpendCache stores so a non-active host can persist its spend. */
@Serializable
private data class AidenUsageBotSpendSnapshotRecord(
    val botId: String,
    val name: String,
    val avatar: AidenBotAvatarRecipe,
    val spentUsd: Double,
    val limitUsd: Double?,
    val periodStartEpochMs: Long
)

private val aidenUsageBotSpendSnapshotSerializer =
    ListSerializer(AidenUsageBotSpendSnapshotRecord.serializer())

internal fun aidenUsageBotSpendCacheKey(deviceId: String): String = "usage-by-bot\u0000$deviceId"

internal fun aidenUsageStoreBotSpend(
    cache: AidenReadSnapshotCache,
    instanceId: String,
    deviceId: String,
    spend: List<AidenUsageBotSpend>
): Boolean = cache.store(
    instanceId,
    aidenUsageBotSpendCacheKey(deviceId),
    spend.map { row ->
        val recipe = when (val semantic = row.avatar) {
            is AidenBotSemanticAvatar.Recipe -> semantic.recipe
        }
        AidenUsageBotSpendSnapshotRecord(
            botId = row.botId,
            name = row.name,
            avatar = recipe,
            spentUsd = row.spentUsd,
            limitUsd = row.limitUsd,
            periodStartEpochMs = row.periodStart.toEpochMilli()
        )
    },
    aidenUsageBotSpendSnapshotSerializer
)

private fun AidenUsageTokens.plusTokens(other: AidenUsageTokens): AidenUsageTokens = AidenUsageTokens(
    input = input + other.input,
    output = output + other.output,
    cacheRead = cacheRead + other.cacheRead,
    cacheWrite = cacheWrite + other.cacheWrite,
    cacheWrite1h = if (cacheWrite1h == null && other.cacheWrite1h == null) {
        null
    } else {
        (cacheWrite1h ?: 0) + (other.cacheWrite1h ?: 0)
    },
    reasoning = reasoning + other.reasoning,
    total = total + other.total
)

private fun AidenUsageDay.plus(other: AidenUsageDay): AidenUsageDay = AidenUsageDay(
    date = date,
    requests = requests + other.requests,
    reportedTokenRequests = reportedTokenRequests + other.reportedTokenRequests,
    unmeteredRequests = unmeteredRequests + other.unmeteredRequests,
    tokens = tokens.plusTokens(other.tokens),
    hostedCostUsd = hostedCostUsd + other.hostedCostUsd
)

private fun AidenUsageModel.plus(other: AidenUsageModel): AidenUsageModel = AidenUsageModel(
    providerId = providerId,
    providerLabel = providerLabel,
    modelId = modelId,
    modelLabel = modelLabel,
    local = local,
    requests = requests + other.requests,
    reportedTokenRequests = reportedTokenRequests + other.reportedTokenRequests,
    unmeteredRequests = unmeteredRequests + other.unmeteredRequests,
    tokens = tokens.plusTokens(other.tokens),
    hostedCostUsd = hostedCostUsd + other.hostedCostUsd
)

private fun aidenUsageStreaks(sortedEpochDays: List<Long>): Pair<Int, Int> {
    if (sortedEpochDays.isEmpty()) return 0 to 0
    var longest = 1
    var run = 1
    for (index in 1 until sortedEpochDays.size) {
        run = if (sortedEpochDays[index] == sortedEpochDays[index - 1] + 1L) run + 1 else 1
        if (run > longest) longest = run
    }
    return run to longest
}

/** One merged summary across every counted computer for the month card and details list. */
fun aidenUsageMergedSummary(
    readings: List<AidenUsageHostReading>,
    window: AidenUsageWindow
): AidenUsageSummary? {
    val summaries = AidenUsageHostReading.currentMonthOnly(readings, window)
        .filter { it.isCounted }
        .mapNotNull { it.summary }
    if (summaries.isEmpty()) return null
    if (summaries.size == 1) return summaries.single()
    val daysByDate = LinkedHashMap<String, AidenUsageDay>()
    for (day in summaries.flatMap { it.days }) {
        val prior = daysByDate[day.date]
        daysByDate[day.date] = if (prior == null) day else prior.plus(day)
    }
    val modelsById = LinkedHashMap<String, AidenUsageModel>()
    for (model in summaries.flatMap { it.models }) {
        val prior = modelsById[model.id]
        modelsById[model.id] = if (prior == null) model else prior.plus(model)
    }
    val mergedDays = daysByDate.values.sortedBy { it.date }
    val activeEpochDays = mergedDays
        .filter { it.tokens.total > 0 || it.requests > 0 }
        .mapNotNull { day ->
            try {
                LocalDate.parse(day.date).toEpochDay()
            } catch (_: DateTimeParseException) {
                null
            }
        }
        .distinct()
        .sorted()
    val (currentStreak, longestStreak) = aidenUsageStreaks(activeEpochDays)
    val activeDays = if (mergedDays.isNotEmpty()) activeEpochDays.size else summaries.sumOf { it.totals.activeDays }
    val totals = AidenUsageTotals(
        requests = summaries.sumOf { it.totals.requests },
        completedRequests = summaries.sumOf { it.totals.completedRequests },
        failedRequests = summaries.sumOf { it.totals.failedRequests },
        cancelledRequests = summaries.sumOf { it.totals.cancelledRequests },
        reportedTokenRequests = summaries.sumOf { it.totals.reportedTokenRequests },
        unmeteredRequests = summaries.sumOf { it.totals.unmeteredRequests },
        localRequests = summaries.sumOf { it.totals.localRequests },
        costedRequests = summaries.sumOf { it.totals.costedRequests },
        unpricedHostedRequests = summaries.sumOf { it.totals.unpricedHostedRequests },
        hostedCostUsd = summaries.sumOf { it.totals.hostedCostUsd },
        activeDays = activeDays,
        currentStreak = currentStreak,
        longestStreak = longestStreak,
        tokens = summaries.map { it.totals.tokens }.reduce { acc, next -> acc.plusTokens(next) }
    )
    return AidenUsageSummary(
        range = window.range,
        startDate = summaries.map { it.startDate }.minOrNull() ?: "",
        endDate = summaries.map { it.endDate }.maxOrNull() ?: "",
        totals = totals,
        days = mergedDays,
        models = modelsById.values.toList()
    )
}

/**
 * Usage as a bottom sheet: one figure for this month (or the last 30 days on older computers),
 * its days as a heatmap, the calendar month's breakdown, spend by Bot, and the most used models.
 */
@Composable
fun AidenUsageSheet(
    summary: AidenUsageSummary,
    providers: List<AidenProvider>,
    onDismiss: () -> Unit,
    coordinator: AidenRemoteCoordinator? = null,
    botSectionOverride: AidenUsageBotSection? = null
) {
    val palette = AidenTheme.palette
    val locale = Locale.getDefault()
    val integer = remember(locale) { NumberFormat.getIntegerInstance(locale) }
    val window = remember(summary) { aidenUsageWindowForSummary(summary) }
    val reading = remember(summary, window) {
        AidenUsageHostReading("active", "", AidenUsageHostPhase.ANSWERED, summary)
    }
    val localFormat = stringResource(R.string.usage_provider_local)
    val overview = remember(reading, window, localFormat) { AidenUsageOverview.make(listOf(reading), window, localFormat) }
    val loadedBotSection = rememberAidenUsageBotSection(coordinator)
    val botSection = botSectionOverride ?: loadedBotSection
    val heatmap = remember(overview) { overview.days }
    val maximumDailyTokens = remember(heatmap) { (heatmap.maxOfOrNull { it.tokens } ?: 0).coerceAtLeast(1) }
    var selectedDate by rememberSaveable(summary.startDate, summary.endDate) { mutableStateOf<String?>(null) }
    val selectedDay = heatmap.firstOrNull { it.date == selectedDate }
    val availableMonths = remember(summary) { aidenUsageAvailableMonths(summary) }
    val now = remember { Instant.now() }
    var selectedMonthText by rememberSaveable(summary.startDate, summary.endDate) {
        mutableStateOf((availableMonths.lastOrNull() ?: aidenUsageCurrentMonth(now)).toString())
    }
    val selectedMonth = aidenUsageParseMonth(selectedMonthText)
        ?: availableMonths.lastOrNull()
        ?: aidenUsageCurrentMonth(now)

    LazyColumn(
        modifier = Modifier.fillMaxWidth().fillMaxHeight(.92f).navigationBarsPadding(),
        contentPadding = PaddingValues(start = 20.dp, end = 20.dp, bottom = 36.dp),
        verticalArrangement = Arrangement.spacedBy(24.dp)
    ) {
        item(key = "header") {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth().padding(top = 2.dp)
            ) {
                Spacer(Modifier.size(48.dp))
                Text(
                    stringResource(R.string.usage_title),
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    modifier = Modifier.weight(1f)
                )
                TextButton(contentPadding = AidenButtonDefaults.TextContentPadding, onClick = onDismiss, modifier = Modifier.heightIn(min = 48.dp)) {
                    Text(stringResource(R.string.action_done), color = palette.accentText)
                }
            }
        }
        aidenUsagePageItems(
            overview = overview,
            readings = listOf(reading),
            providers = providers,
            botSection = botSection,
            summary = summary,
            window = window,
            selectedDate = selectedDate,
            onSelectDate = { date -> selectedDate = aidenUsageToggleSelectedDay(selectedDate, date) },
            selectedDay = selectedDay,
            selectedMonth = selectedMonth,
            availableMonths = availableMonths,
            onSelectMonth = { month -> selectedMonthText = month.toString() },
            now = now,
            locale = locale,
            integer = integer
        )
    }
}

/**
 * Full-screen Usage page, matching the iOS page: calendar month, tokens hero with heatmap
 * and hosted cost row, most used models, By Bot and computers. The drawer's Usage route can
 * show this directly; [onNavigateBack] is null when it is a root destination.
 */
@Composable
fun AidenUsageScreen(
    coordinator: AidenRemoteCoordinator,
    onNavigateBack: (() -> Unit)?,
    modifier: Modifier = Modifier,
    hostRegistry: AidenHostRegistry? = null
) {
    if (hostRegistry != null) {
        val hostStates by hostRegistry.hostStates.collectAsStateWithLifecycle()
        if (hostStates.size >= 2) {
            AidenMultiHostUsageScreen(
                coordinator = coordinator,
                hostRegistry = hostRegistry,
                hostStates = hostStates,
                onNavigateBack = onNavigateBack,
                modifier = modifier
            )
            return
        }
    }
    AidenSingleHostUsageScreen(
        coordinator = coordinator,
        onNavigateBack = onNavigateBack,
        modifier = modifier
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AidenSingleHostUsageScreen(
    coordinator: AidenRemoteCoordinator,
    onNavigateBack: (() -> Unit)?,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val showsUp = LocalAidenShowsUpNavigation.current
    val locale = Locale.getDefault()
    val integer = remember(locale) { NumberFormat.getIntegerInstance(locale) }
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val client by coordinator.client.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val installation = installations.firstOrNull { it.id == activeId }
    var retryKey by remember { mutableIntStateOf(0) }
    var isPullRefreshing by remember { mutableStateOf(false) }
    var summary by remember(installation?.id) { mutableStateOf<AidenUsageSummary?>(null) }
    var window by remember(installation?.id) {
        mutableStateOf(aidenUsageChooseWindow(installation, serverInfo, null))
    }
    var phase by remember(installation?.id) { mutableStateOf(AidenUsageHostPhase.LOADING) }
    var monthRefused by remember(installation?.id) { mutableStateOf(false) }
    var errorMessage by remember(installation?.id) { mutableStateOf<String?>(null) }
    var providers by remember(installation?.id) { mutableStateOf<List<AidenProvider>>(emptyList()) }
    val botSection = rememberAidenUsageBotSection(coordinator, refreshKey = retryKey)
    val now = Instant.now()
    val loadFailedFallback = stringResource(R.string.usage_load_error_fallback)
    val localFormat = stringResource(R.string.usage_provider_local)

    LaunchedEffect(client, installation?.id, serverInfo, connectionState, retryKey) {
        val inst = installation
        if (inst == null) {
            phase = AidenUsageHostPhase.NOT_SHARED
            summary = null
            errorMessage = null
            return@LaunchedEffect
        }
        if (!inst.hasNegotiatedAccess(AidenRemoteCapability.SERVER_READ)) {
            phase = AidenUsageHostPhase.NOT_SHARED
            summary = null
            errorMessage = null
            return@LaunchedEffect
        }
        val cl = client
        val requestInstance = coordinator.activeInstanceId
        try {
            val cachedMonth = withContext(Dispatchers.IO) {
                coordinator.usageCache.load(inst.instanceId, AidenUsageWindow.MONTH.range)
                    ?.takeIf { aidenUsageSummaryIsCurrentMonth(it) }
            }
            val cachedThirty = withContext(Dispatchers.IO) {
                coordinator.usageCache.load(inst.instanceId, AidenUsageWindow.LAST_30_DAYS.range)
            }
            if (coordinator.activeInstanceId != inst.instanceId) return@LaunchedEffect
            val chosen = if (monthRefused) AidenUsageWindow.LAST_30_DAYS else aidenUsageChooseWindow(inst, serverInfo, cachedMonth)
            window = chosen
            val shown = summary
            if (shown == null || shown.range != chosen.range ||
                (chosen == AidenUsageWindow.MONTH && !aidenUsageSummaryIsCurrentMonth(shown))
            ) {
                summary = when (chosen) {
                    AidenUsageWindow.MONTH -> cachedMonth
                    AidenUsageWindow.LAST_30_DAYS -> cachedThirty
                }
            }
            if (cl == null || connectionState != AidenConnectionState.CONNECTED || requestInstance != inst.instanceId) {
                phase = if (connectionState == AidenConnectionState.CONNECTING) {
                    AidenUsageHostPhase.LOADING
                } else {
                    AidenUsageHostPhase.OFFLINE
                }
                return@LaunchedEffect
            }
            phase = AidenUsageHostPhase.LOADING
            errorMessage = null
            var requestWindow = chosen
            try {
                val fresh = try {
                    cl.usage(requestWindow.range)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (requestWindow == AidenUsageWindow.MONTH && AidenUsageWindow.refusesMonth(e)) {
                        if (!coordinator.holdsReadAuthority(cl, requestInstance)) return@LaunchedEffect
                        monthRefused = true
                        requestWindow = AidenUsageWindow.LAST_30_DAYS
                        window = AidenUsageWindow.LAST_30_DAYS
                        if (summary?.range != AidenUsageWindow.LAST_30_DAYS.range) summary = cachedThirty
                        cl.usage(AidenUsageWindow.LAST_30_DAYS.range)
                    } else {
                        throw e
                    }
                }
                if (!coordinator.holdsReadAuthority(cl, requestInstance)) return@LaunchedEffect
                if (fresh.range != window.range) {
                    throw AidenRemoteClientException.InvalidResponse()
                }
                summary = fresh
                window = aidenUsageWindowForSummary(fresh)
                phase = AidenUsageHostPhase.ANSWERED
                errorMessage = null
                withContext(Dispatchers.IO) {
                    if (coordinator.holdsReadAuthority(cl, requestInstance)) {
                        coordinator.usageCache.store(requestInstance, fresh)
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (!coordinator.holdsReadAuthority(cl, requestInstance)) return@LaunchedEffect
                val server = e as? AidenRemoteClientException.Server
                if (server?.isCredentialRevoked == true) {
                    summary = null
                    providers = emptyList()
                    phase = AidenUsageHostPhase.NOT_SHARED
                    coordinator.removeInstallation(inst.id)
                    return@LaunchedEffect
                }
                errorMessage = e.message ?: loadFailedFallback
                phase = AidenUsageHostPhase.FAILED
            }
            try {
                val freshProviders = cl.modelCatalog().providers
                if (coordinator.holdsReadAuthority(cl, requestInstance)) providers = freshProviders
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val server = e as? AidenRemoteClientException.Server
                if (server?.isCredentialRevoked == true && coordinator.holdsReadAuthority(cl, requestInstance)) {
                    summary = null
                    providers = emptyList()
                    phase = AidenUsageHostPhase.NOT_SHARED
                    coordinator.removeInstallation(inst.id)
                }
                // Keep the last providers; artwork is optional.
            }
        } finally {
            isPullRefreshing = false
        }
    }

    val currentWindow = window
    val reading = AidenUsageHostReading(
        instanceId = installation?.instanceId.orEmpty(),
        name = installation?.name.orEmpty(),
        phase = phase,
        summary = summary
    )
    val overview = remember(reading, currentWindow, localFormat) { AidenUsageOverview.make(listOf(reading), currentWindow, localFormat) }
    var selectedDate by remember(summary?.startDate, summary?.endDate) { mutableStateOf<String?>(null) }
    val availableMonths = remember(summary) { summary?.let(::aidenUsageAvailableMonths).orEmpty() }
    var selectedMonthText by rememberSaveable(summary?.startDate, summary?.endDate) {
        mutableStateOf((availableMonths.lastOrNull() ?: aidenUsageCurrentMonth(now)).toString())
    }
    val selectedMonth = aidenUsageParseMonth(selectedMonthText) ?: availableMonths.lastOrNull() ?: aidenUsageCurrentMonth(now)
    val selectedDay = overview.days.firstOrNull { it.date == selectedDate }

    Scaffold(
        modifier = modifier,
        containerColor = palette.canvas,
        topBar = {
            TopAppBar(
                title = { Text(stringResource(R.string.usage_title), fontWeight = FontWeight.SemiBold) },
                navigationIcon = {
                    if (showsUp && onNavigateBack != null) {
                        IconButton(onClick = onNavigateBack) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.action_back), tint = palette.foreground)
                        }
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = palette.canvas, titleContentColor = palette.foreground)
            )
        }
    ) { padding ->
        val pageModifier = Modifier.fillMaxSize().padding(padding).aidenReadableWidth()
        when {
            phase == AidenUsageHostPhase.NOT_SHARED -> AidenEmptyState(
                icon = Icons.Default.CloudOff,
                title = stringResource(R.string.usage_not_shared_title),
                body = stringResource(R.string.usage_not_shared_this),
                modifier = pageModifier
            )
            summary == null && phase == AidenUsageHostPhase.LOADING -> AidenUsageSkeleton(pageModifier)
            summary == null && errorMessage != null -> AidenEmptyState(
                icon = Icons.Default.CloudOff,
                title = stringResource(R.string.usage_load_failed_title),
                body = stringResource(R.string.usage_load_failed_body),
                modifier = pageModifier,
                action = { AidenPrimaryButton(text = stringResource(R.string.action_try_again), onClick = { retryKey += 1 }) }
            )
            summary == null -> AidenEmptyState(
                icon = Icons.Default.CloudOff,
                title = stringResource(R.string.usage_unavailable_title),
                body = stringResource(R.string.usage_unavailable_body),
                modifier = pageModifier,
                action = { AidenPrimaryButton(text = stringResource(R.string.action_try_again), onClick = { retryKey += 1 }) }
            )
            else -> PullToRefreshBox(
                isRefreshing = isPullRefreshing,
                onRefresh = {
                    isPullRefreshing = true
                    retryKey += 1
                },
                modifier = pageModifier
            ) {
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(horizontal = 20.dp, vertical = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(24.dp)
                ) {
                    aidenUsagePageItems(
                        overview = overview,
                        readings = listOf(reading),
                        providers = providers,
                        botSection = botSection,
                        summary = summary,
                        window = currentWindow,
                        selectedDate = selectedDate,
                        onSelectDate = { date -> selectedDate = aidenUsageToggleSelectedDay(selectedDate, date) },
                        selectedDay = selectedDay,
                        selectedMonth = selectedMonth,
                        availableMonths = availableMonths,
                        onSelectMonth = { month -> selectedMonthText = month.toString() },
                        now = now,
                        locale = locale,
                        integer = integer
                    )
                }
            }
        }
    }
}

private data class AidenMultiHostUsageEntry(
    val summary: AidenUsageSummary? = null,
    val phase: AidenUsageHostPhase = AidenUsageHostPhase.LOADING,
    val botSpend: List<AidenUsageBotSpend>? = null,
    val botPhase: AidenUsageHostPhase = AidenUsageHostPhase.LOADING
)

/**
 * Whether a reply from [client] still belongs to the current pairing of [instanceId]: the
 * host connection must still hold the same client and the pairing saved for the computer,
 * so an unpaired or re-paired host can never publish stale data.
 */
internal fun aidenUsageClientCurrent(
    connectionClient: AidenRemoteClient?,
    connectionPairing: AidenPairingIdentity?,
    installationPairing: AidenPairingIdentity?,
    client: AidenRemoteClient
): Boolean = connectionClient === client &&
    connectionPairing != null &&
    connectionPairing == installationPairing

private fun aidenUsageClientCurrent(
    coordinator: AidenRemoteCoordinator,
    hostRegistry: AidenHostRegistry,
    instanceId: String,
    client: AidenRemoteClient
): Boolean {
    val connection = hostRegistry.connection(instanceId) ?: return false
    val installation = coordinator.installationStore.installations.value
        .firstOrNull { it.instanceId == instanceId } ?: return false
    return aidenUsageClientCurrent(
        connectionClient = connection.client,
        connectionPairing = connection.pairing,
        installationPairing = installation.pairing,
        client = client
    )
}

/**
 * Usage across every paired computer: each reachable computer answers its own usage and
 * spend by Bot concurrently, and this screen adds them up. Offline computers are excluded
 * and named in an honest banner; a single computer filter narrows the aggregate.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AidenMultiHostUsageScreen(
    coordinator: AidenRemoteCoordinator,
    hostRegistry: AidenHostRegistry,
    hostStates: List<AidenHostSummaryState>,
    onNavigateBack: (() -> Unit)?,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val showsUp = LocalAidenShowsUpNavigation.current
    val locale = Locale.getDefault()
    val integer = remember(locale) { NumberFormat.getIntegerInstance(locale) }
    val now = remember { Instant.now() }
    val localFormat = stringResource(R.string.usage_provider_local)
    var selectedMachineId by rememberSaveable(hostRegistry) { mutableStateOf<String?>(null) }
    val hostIds = remember(hostStates) { hostStates.map { it.instanceId } }
    val filter = remember(selectedMachineId, hostIds) {
        (selectedMachineId?.let { AidenUnifiedMachineFilter.Machine(it) } ?: AidenUnifiedMachineFilter.All)
            .settled(hostIds)
    }
    LaunchedEffect(filter, hostIds) {
        val settledId = filter.machineId
        if (settledId != selectedMachineId) selectedMachineId = settledId
    }
    var retryKey by remember { mutableIntStateOf(0) }
    var isPullRefreshing by remember { mutableStateOf(false) }
    var monthRefused by remember(hostRegistry) { mutableStateOf(false) }
    val window = if (monthRefused) AidenUsageWindow.LAST_30_DAYS else AidenUsageWindow.MONTH
    var loadedWindow by remember { mutableStateOf<AidenUsageWindow?>(null) }
    var entries by remember { mutableStateOf<Map<String, AidenMultiHostUsageEntry>>(emptyMap()) }
    var providers by remember { mutableStateOf<List<AidenProvider>>(emptyList()) }
    val listState = rememberLazyListState()
    val scrollScope = rememberCoroutineScope()
    val hostKey = remember(hostStates) {
        hostStates.joinToString("|") { state ->
            val connection = hostRegistry.connection(state.instanceId)
            "${state.instanceId}:${state.connectionState.ordinal}:${state.isRevoked}:${state.serverInfo != null}:" +
                "${System.identityHashCode(connection?.client)}:${connection?.pairing?.pairedAt}:" +
                "${state.installation.deviceCapabilities.size}"
        }
    }

    LaunchedEffect(hostRegistry, hostKey, window, retryKey) {
        try {
            if (loadedWindow != window) {
                loadedWindow = window
                entries = emptyMap()
            }
            fun updateEntry(instanceId: String, transform: (AidenMultiHostUsageEntry) -> AidenMultiHostUsageEntry) {
                val current = entries[instanceId] ?: AidenMultiHostUsageEntry()
                entries = entries + (instanceId to transform(current))
            }
            val sharingTargets = hostStates.filter { state ->
                state.installation.hasNegotiatedAccess(AidenRemoteCapability.SERVER_READ) && !state.isRevoked
            }
            val connectedTargets = sharingTargets.filter { state ->
                state.connectionState == AidenConnectionState.CONNECTED &&
                    hostRegistry.connection(state.instanceId)?.client != null
            }
            val initial = hostStates.associate { state ->
                val shares = state.installation.hasNegotiatedAccess(AidenRemoteCapability.SERVER_READ)
                val connection = hostRegistry.connection(state.instanceId)
                val connected = !state.isRevoked &&
                    state.connectionState == AidenConnectionState.CONNECTED &&
                    connection?.client != null
                val phase = when {
                    !shares -> AidenUsageHostPhase.NOT_SHARED
                    connected -> AidenUsageHostPhase.LOADING
                    state.connectionState == AidenConnectionState.CONNECTING -> AidenUsageHostPhase.LOADING
                    else -> AidenUsageHostPhase.OFFLINE
                }
                val existing = entries[state.instanceId]
                val keptSummary = aidenUsageRetainedSummary(existing?.summary, phase, window)
                val keptBotSpend = existing?.botSpend?.takeIf { phase != AidenUsageHostPhase.NOT_SHARED }
                val botPhase = when {
                    !shares -> AidenUsageHostPhase.NOT_SHARED
                    connected -> existing?.botPhase?.takeIf { it != AidenUsageHostPhase.OFFLINE } ?: AidenUsageHostPhase.LOADING
                    state.connectionState == AidenConnectionState.CONNECTING -> AidenUsageHostPhase.LOADING
                    else -> AidenUsageHostPhase.OFFLINE
                }
                val normalizedBotPhase = if (botPhase == AidenUsageHostPhase.ANSWERED && keptBotSpend == null) {
                    AidenUsageHostPhase.LOADING
                } else {
                    botPhase
                }
                state.instanceId to AidenMultiHostUsageEntry(
                    summary = keptSummary,
                    phase = phase,
                    botSpend = keptBotSpend,
                    botPhase = normalizedBotPhase
                )
            }
            entries = initial
            if (sharingTargets.isNotEmpty()) {
                val cached = withContext(Dispatchers.IO) {
                    sharingTargets.associate { state ->
                        val installation = state.installation
                        val summary = if (window == AidenUsageWindow.MONTH) {
                            coordinator.usageCache.load(installation.instanceId, AidenUsageWindow.MONTH.range)
                                ?.takeIf { aidenUsageSummaryIsCurrentMonth(it) }
                        } else {
                            coordinator.usageCache.load(installation.instanceId, window.range)
                        }
                        val botSpend = AidenUsageBotSpendCache.load(
                            coordinator.readSnapshotCache,
                            installation.instanceId,
                            installation.deviceId
                        )
                        state.instanceId to (summary to botSpend)
                    }
                }
                for ((instanceId, pair) in cached) {
                    val current = entries[instanceId] ?: continue
                    val (cachedSummary, cachedBotSpend) = pair
                    if (current.summary == null && cachedSummary != null && cachedSummary.range == window.range) {
                        updateEntry(instanceId) { it.copy(summary = cachedSummary) }
                    }
                    if (current.botSpend == null && cachedBotSpend != null) {
                        updateEntry(instanceId) { it.copy(botSpend = cachedBotSpend) }
                    }
                }
            }
            var fallbackRequested = false
            if (connectedTargets.isNotEmpty()) {
                coroutineScope {
                    val usageJobs = connectedTargets.map { state ->
                        val instanceId = state.instanceId
                        val client = hostRegistry.connection(instanceId)?.client ?: return@map null
                        async {
                            try {
                                val fresh = client.usage(window.range)
                                if (!aidenUsageClientCurrent(coordinator, hostRegistry, instanceId, client)) return@async
                                if (fresh.range != window.range) throw AidenRemoteClientException.InvalidResponse()
                                updateEntry(instanceId) {
                                    it.copy(summary = fresh, phase = AidenUsageHostPhase.ANSWERED)
                                }
                                withContext(Dispatchers.IO) {
                                    if (aidenUsageClientCurrent(coordinator, hostRegistry, instanceId, client)) {
                                        coordinator.usageCache.store(instanceId, fresh)
                                    }
                                }
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: Exception) {
                                if (!aidenUsageClientCurrent(coordinator, hostRegistry, instanceId, client)) return@async
                                if (window == AidenUsageWindow.MONTH && AidenUsageWindow.refusesMonth(e)) {
                                    fallbackRequested = true
                                    return@async
                                }
                                val server = e as? AidenRemoteClientException.Server
                                if (server?.isCredentialRevoked == true) {
                                    updateEntry(instanceId) {
                                        it.copy(summary = null, phase = AidenUsageHostPhase.NOT_SHARED)
                                    }
                                    coordinator.removeInstallation(instanceId)
                                } else {
                                    updateEntry(instanceId) { it.copy(phase = AidenUsageHostPhase.FAILED) }
                                }
                            }
                        }
                    }
                    val botJobs = connectedTargets.map { state ->
                        val instanceId = state.instanceId
                        val client = hostRegistry.connection(instanceId)?.client ?: return@map null
                        val offered = aidenUsageBotSpendingOffered(state.installation, state.serverInfo)
                        when (offered) {
                            false -> {
                                updateEntry(instanceId) {
                                    it.copy(botSpend = null, botPhase = AidenUsageHostPhase.NOT_SHARED)
                                }
                                null
                            }
                            null -> {
                                updateEntry(instanceId) { it.copy(botPhase = AidenUsageHostPhase.LOADING) }
                                null
                            }
                            true -> {
                                val deviceId = state.installation.deviceId
                                async {
                                    try {
                                        val pair = coroutineScope {
                                            val spending = async { client.botSpending() }
                                            val bots = async {
                                                try {
                                                    client.bots().bots
                                                } catch (e: CancellationException) {
                                                    throw e
                                                } catch (_: Exception) {
                                                    null
                                                }
                                            }
                                            spending.await() to bots.await()
                                        }
                                        if (!aidenUsageClientCurrent(coordinator, hostRegistry, instanceId, client)) return@async
                                        val named = AidenUsageBotSpend.named(pair.first, pair.second.orEmpty())
                                        updateEntry(instanceId) {
                                            it.copy(botSpend = named, botPhase = AidenUsageHostPhase.ANSWERED)
                                        }
                                        withContext(Dispatchers.IO) {
                                            if (aidenUsageClientCurrent(coordinator, hostRegistry, instanceId, client)) {
                                                aidenUsageStoreBotSpend(
                                                    coordinator.readSnapshotCache,
                                                    instanceId,
                                                    deviceId,
                                                    named
                                                )
                                            }
                                        }
                                    } catch (e: CancellationException) {
                                        throw e
                                    } catch (e: Exception) {
                                        if (!aidenUsageClientCurrent(coordinator, hostRegistry, instanceId, client)) return@async
                                        val server = e as? AidenRemoteClientException.Server
                                        when {
                                            server?.isCredentialRevoked == true -> {
                                                updateEntry(instanceId) {
                                                    it.copy(botSpend = null, botPhase = AidenUsageHostPhase.NOT_SHARED)
                                                }
                                                coordinator.removeInstallation(instanceId)
                                            }
                                            server?.statusCode == 404 || server?.body?.code == AidenRemoteErrorCode.NOT_FOUND -> {
                                                updateEntry(instanceId) {
                                                    it.copy(botSpend = null, botPhase = AidenUsageHostPhase.NOT_SHARED)
                                                }
                                            }
                                            else -> updateEntry(instanceId) {
                                                it.copy(botPhase = AidenUsageHostPhase.FAILED)
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    val providerJobs = connectedTargets.map { state ->
                        val instanceId = state.instanceId
                        val client = hostRegistry.connection(instanceId)?.client ?: return@map null
                        async {
                            try {
                                val fresh = client.modelCatalog().providers
                                if (aidenUsageClientCurrent(coordinator, hostRegistry, instanceId, client)) {
                                    fresh
                                } else {
                                    null
                                }
                            } catch (e: CancellationException) {
                                throw e
                            } catch (_: Exception) {
                                // Keep the last providers; artwork is optional.
                                null
                            }
                        }
                    }
                    usageJobs.filterNotNull().forEach { it.await() }
                    botJobs.filterNotNull().forEach { it.await() }
                    val freshProviders = providerJobs.filterNotNull().mapNotNull { it.await() }
                    if (freshProviders.isNotEmpty()) {
                        providers = aidenUsageMergeProviders(freshProviders)
                    }
                }
            }
            if (fallbackRequested && !monthRefused) {
                monthRefused = true
                entries = emptyMap()
                return@LaunchedEffect
            }
        } finally {
            isPullRefreshing = false
        }
    }

    val readings = hostStates.map { state ->
        val entry = entries[state.instanceId]
        val shares = state.installation.hasNegotiatedAccess(AidenRemoteCapability.SERVER_READ)
        val connection = hostRegistry.connection(state.instanceId)
        val connected = !state.isRevoked &&
            state.connectionState == AidenConnectionState.CONNECTED &&
            connection?.client != null
        val phase = entry?.phase ?: when {
            !shares -> AidenUsageHostPhase.NOT_SHARED
            connected -> AidenUsageHostPhase.LOADING
            state.connectionState == AidenConnectionState.CONNECTING -> AidenUsageHostPhase.LOADING
            else -> AidenUsageHostPhase.OFFLINE
        }
        val summary = aidenUsageRetainedSummary(entry?.summary, phase, window)
        AidenUsageHostReading(
            instanceId = state.instanceId,
            name = state.installation.name,
            phase = phase,
            summary = summary
        )
    }
    val filteredReadings = aidenUsageFilterReadings(readings, filter)
    val overview = remember(filteredReadings, window, localFormat) {
        AidenUsageOverview.make(filteredReadings, window, localFormat)
    }
    val mergedSummary = remember(filteredReadings, window) {
        aidenUsageMergedSummary(filteredReadings, window)
    }
    val allBotSpends = hostStates.mapNotNull { state ->
        val entry = entries[state.instanceId] ?: return@mapNotNull null
        if (entry.botPhase == AidenUsageHostPhase.NOT_SHARED) {
            return@mapNotNull null
        }
        val rows = entry.botSpend ?: return@mapNotNull null
        val isSaved = entry.botPhase == AidenUsageHostPhase.OFFLINE || entry.botPhase == AidenUsageHostPhase.FAILED
        AidenUsageBotMachineSpend(
            instanceId = state.instanceId,
            name = state.installation.name,
            rows = rows,
            isSaved = isSaved
        )
    }
    val filteredBotSpends = aidenUsageFilterBotMachineSpends(allBotSpends, filter)
    val botLoading = hostStates.any { state ->
        if (!filter.matches(state.instanceId)) return@any false
        val entry = entries[state.instanceId] ?: return@any state.installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_READ)
        entry.botPhase == AidenUsageHostPhase.LOADING
    }
    val botSection = remember(filteredBotSpends, botLoading) {
        AidenUsageBotSection.make(filteredBotSpends, isLoading = botLoading)
    }
    val offlineExcluded = aidenUsageOfflineExcluded(filteredReadings)
    val readingsById = remember(readings) { readings.associateBy { it.instanceId } }
    val filterHosts = hostStates.map { state ->
        val reading = readingsById[state.instanceId]
        state.instanceId to (state.installation.name to (reading?.phase == AidenUsageHostPhase.OFFLINE))
    }
    var selectedDate by remember(mergedSummary?.startDate, mergedSummary?.endDate) {
        mutableStateOf<String?>(null)
    }
    val availableMonths = remember(mergedSummary) { mergedSummary?.let(::aidenUsageAvailableMonths).orEmpty() }
    var selectedMonthText by rememberSaveable(mergedSummary?.startDate, mergedSummary?.endDate) {
        mutableStateOf((availableMonths.lastOrNull() ?: aidenUsageCurrentMonth(now)).toString())
    }
    val selectedMonth = aidenUsageParseMonth(selectedMonthText)
        ?: availableMonths.lastOrNull()
        ?: aidenUsageCurrentMonth(now)
    val selectedDay = overview.days.firstOrNull { it.date == selectedDate }
    val nothingShared = filteredReadings.isNotEmpty() &&
        filteredReadings.all { it.phase == AidenUsageHostPhase.NOT_SHARED }

    Scaffold(
        modifier = modifier,
        containerColor = palette.canvas,
        topBar = {
            TopAppBar(
                title = { Text(stringResource(R.string.usage_title), fontWeight = FontWeight.SemiBold) },
                navigationIcon = {
                    if (showsUp && onNavigateBack != null) {
                        IconButton(onClick = onNavigateBack) {
                            Icon(
                                Icons.AutoMirrored.Filled.ArrowBack,
                                contentDescription = stringResource(R.string.action_back),
                                tint = palette.foreground
                            )
                        }
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(
                    containerColor = palette.canvas,
                    titleContentColor = palette.foreground
                )
            )
        }
    ) { padding ->
        val reduceMotion = aidenReduceMotion()
        val pageModifier = Modifier
            .fillMaxSize()
            .padding(padding)
            .aidenReadableWidth()
        Column(modifier = pageModifier) {
            AidenUsageComputerFilterStrip(
                hosts = filterHosts,
                selected = filter,
                onSelect = { selectedMachineId = it.machineId },
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 6.dp)
            )
            AnimatedVisibility(
                visible = offlineExcluded.isNotEmpty(),
                enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)) + expandVertically(AidenMotion.short(reduceMotion)),
                exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)) + shrinkVertically(AidenMotion.short(reduceMotion))
            ) {
                AidenUsageOfflineBanner(
                    names = offlineExcluded.map { it.name },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 20.dp, vertical = 4.dp)
                )
            }
            val contentPhase = when {
                nothingShared -> "not-shared"
                overview.isPlaceholder -> "loading"
                !overview.hasFigures -> "empty"
                else -> "content"
            }
            AnimatedContent(
                targetState = contentPhase,
                transitionSpec = {
                    fadeIn(AidenMotion.nonSpatial(reduceMotion)) togetherWith
                        fadeOut(AidenMotion.nonSpatial(reduceMotion))
                },
                label = "usage_multi_host_phase",
                modifier = Modifier.weight(1f).fillMaxWidth()
            ) { phase ->
                when (phase) {
                    "not-shared" -> AidenEmptyState(
                        icon = Icons.Default.CloudOff,
                        title = stringResource(R.string.usage_not_shared_title),
                        body = stringResource(R.string.usage_not_shared_this),
                        modifier = Modifier.fillMaxSize()
                    )
                    "loading" -> AidenUsageSkeleton(Modifier.fillMaxSize())
                    "empty" -> {
                        val failed = filteredReadings.any { it.phase == AidenUsageHostPhase.FAILED }
                        AidenEmptyState(
                            icon = Icons.Default.CloudOff,
                            title = stringResource(
                                if (failed) R.string.usage_load_failed_title else R.string.usage_unavailable_title
                            ),
                            body = stringResource(
                                if (failed) R.string.usage_load_failed_body else R.string.usage_unavailable_body
                            ),
                            modifier = Modifier.fillMaxSize(),
                            action = {
                                AidenPrimaryButton(
                                    text = stringResource(R.string.action_try_again),
                                    onClick = { retryKey += 1 }
                                )
                            }
                        )
                    }
                    else -> PullToRefreshBox(
                        isRefreshing = isPullRefreshing,
                        onRefresh = {
                            isPullRefreshing = true
                            retryKey += 1
                        },
                        modifier = Modifier.fillMaxSize()
                    ) {
                        LazyColumn(
                            state = listState,
                            modifier = Modifier.fillMaxSize(),
                            contentPadding = PaddingValues(horizontal = 20.dp, vertical = 12.dp),
                            verticalArrangement = Arrangement.spacedBy(24.dp)
                        ) {
                            aidenUsagePageItems(
                                overview = overview,
                                readings = filteredReadings,
                                providers = providers,
                                botSection = botSection,
                                summary = mergedSummary,
                                window = window,
                                selectedDate = selectedDate,
                                onSelectDate = { date -> selectedDate = aidenUsageToggleSelectedDay(selectedDate, date) },
                                selectedDay = selectedDay,
                                selectedMonth = selectedMonth,
                                availableMonths = availableMonths,
                                onSelectMonth = { month -> selectedMonthText = month.toString() },
                                now = now,
                                locale = locale,
                                integer = integer,
                                onSelectComputer = { instanceId ->
                                    selectedMachineId = instanceId
                                    scrollScope.launch {
                                        if (reduceMotion) {
                                            listState.scrollToItem(0)
                                        } else {
                                            listState.animateScrollToItem(0)
                                        }
                                    }
                                }
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenUsageComputerFilterStrip(
    hosts: List<Pair<String, Pair<String, Boolean>>>,
    selected: AidenUnifiedMachineFilter,
    onSelect: (AidenUnifiedMachineFilter) -> Unit,
    modifier: Modifier = Modifier
) {
    if (hosts.size < 2) return
    val offlineLabel = stringResource(R.string.machine_status_offline)
    Row(
        modifier = modifier
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 20.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        val allLabel = stringResource(R.string.machines_filter_all_cd)
        AidenUsageFilterChip(
            label = allLabel,
            selected = selected == AidenUnifiedMachineFilter.All,
            spokenName = allLabel,
            onClick = { onSelect(AidenUnifiedMachineFilter.All) }
        )
        hosts.forEach { (instanceId, pair) ->
            val (name, isOffline) = pair
            AidenUsageFilterChip(
                label = name,
                selected = selected == AidenUnifiedMachineFilter.Machine(instanceId),
                spokenName = stringResource(R.string.machine_on_cd, name),
                stateDescription = if (isOffline) offlineLabel else null,
                onClick = { onSelect(AidenUnifiedMachineFilter.Machine(instanceId)) }
            )
        }
    }
}

@Composable
private fun AidenUsageFilterChip(
    label: String,
    selected: Boolean,
    spokenName: String,
    onClick: () -> Unit,
    stateDescription: String? = null
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val interaction = remember { MutableInteractionSource() }
    val fill by animateColorAsState(
        targetValue = if (selected) palette.accentFill.fill else palette.raised,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "usage_filter_chip_fill"
    )
    val ink by animateColorAsState(
        targetValue = if (selected) palette.accentFill.content else palette.foreground,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "usage_filter_chip_ink"
    )
    Surface(
        shape = CircleShape,
        color = fill,
        contentColor = ink,
        modifier = Modifier
            .heightIn(min = 48.dp)
            .tactilePress(interaction)
            .selectable(
                selected = selected,
                interactionSource = interaction,
                indication = null,
                role = Role.RadioButton,
                onClick = onClick
            )
            .semantics {
                contentDescription = spokenName
                if (stateDescription != null) this.stateDescription = stateDescription
            }
    ) {
        Box(
            modifier = Modifier
                .padding(horizontal = 14.dp, vertical = 8.dp)
                .clearAndSetSemantics {},
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                color = ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.widthIn(max = 180.dp)
            )
        }
    }
}

@Composable
private fun AidenUsageOfflineBanner(
    names: List<String>,
    modifier: Modifier = Modifier
) {
    if (names.isEmpty()) return
    val palette = AidenTheme.palette
    val offlineLabel = stringResource(R.string.machine_status_offline)
    Surface(
        color = palette.raised,
        shape = MaterialTheme.shapes.large,
        modifier = modifier
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 10.dp)
                .semantics(mergeDescendants = true) {}
        ) {
            Icon(
                Icons.Default.WifiOff,
                contentDescription = offlineLabel,
                tint = palette.warning,
                modifier = Modifier.size(18.dp)
            )
            Text(
                text = stringResource(R.string.usage_hero_not_counted, names.joinToString(", ")),
                style = MaterialTheme.typography.bodySmall,
                color = palette.warningText
            )
        }
    }
}

@Composable
private fun AidenUsageSkeleton(modifier: Modifier = Modifier) {
    val loadingDescription = stringResource(R.string.usage_loading)
    Column(
        modifier = modifier
            .padding(horizontal = 20.dp, vertical = 12.dp)
            .clearAndSetSemantics { contentDescription = loadingDescription },
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        AidenSkeletonBlock(width = 180.dp, height = 28.dp)
        AidenSkeletonBlock(height = 64.dp, shape = MaterialTheme.shapes.large)
        AidenSkeletonBlock(height = 240.dp, shape = MaterialTheme.shapes.extraLarge)
        AidenSkeletonBlock(height = 140.dp, shape = MaterialTheme.shapes.large)
    }
}

private fun LazyListScope.aidenUsagePageItems(
    overview: AidenUsageOverview,
    readings: List<AidenUsageHostReading>,
    providers: List<AidenProvider>,
    botSection: AidenUsageBotSection,
    summary: AidenUsageSummary?,
    window: AidenUsageWindow,
    selectedDate: String?,
    onSelectDate: (String) -> Unit,
    selectedDay: AidenUsageHeatmapDay?,
    selectedMonth: YearMonth,
    availableMonths: List<YearMonth>,
    onSelectMonth: (YearMonth) -> Unit,
    now: Instant,
    locale: Locale,
    integer: NumberFormat,
    onSelectComputer: ((String) -> Unit)? = null
) {
    if (summary != null) {
        item(key = "month") {
            AidenUsageMonthCard(
                summary = summary,
                selectedMonth = selectedMonth,
                availableMonths = availableMonths,
                onSelectMonth = onSelectMonth,
                now = now
            )
        }
    }
    item(key = "hero") { AidenUsageHeroCard(overview, readings, selectedDate, onSelectDate, selectedDay) }
    item(key = "models") { AidenUsageModelsSection(overview, providers, integer) }
    if (botSection !is AidenUsageBotSection.Hidden) {
        item(key = "by-bot") { AidenUsageByBotSection(botSection) }
    }
    if (readings.size > 1) {
        item(key = "computers") { AidenUsageComputersSection(readings, onSelectComputer) }
    }
    if (summary != null) {
        item(key = "details") { AidenUsageDetailsCard(summary, overview, integer) }
    }
    item(key = "privacy") {
        val palette = AidenTheme.palette
        Row(
            verticalAlignment = Alignment.Top,
            modifier = Modifier.fillMaxWidth()
                .background(palette.accent.copy(alpha = .08f), MaterialTheme.shapes.large)
                .padding(16.dp)
                .semantics(mergeDescendants = true) {}
        ) {
            Icon(Icons.Default.Shield, null, tint = palette.accent, modifier = Modifier.size(24.dp))
            Spacer(Modifier.width(12.dp))
            Text(
                stringResource(R.string.usage_privacy_note),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary
            )
        }
    }
}

@Composable
private fun AidenUsageMonthCard(
    summary: AidenUsageSummary,
    selectedMonth: YearMonth,
    availableMonths: List<YearMonth>,
    onSelectMonth: (YearMonth) -> Unit,
    now: Instant
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val locale = Locale.getDefault()
    val months = availableMonths.ifEmpty { listOf(selectedMonth) }
    val index = months.indexOf(selectedMonth).takeIf { it >= 0 } ?: months.lastIndex
    val integer = remember(locale) { NumberFormat.getIntegerInstance(locale) }
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(
            stringResource(R.string.usage_your_activity),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary,
            modifier = Modifier.padding(start = 4.dp)
        )
        Surface(color = palette.raised, shape = MaterialTheme.shapes.extraLarge, modifier = Modifier.fillMaxWidth()) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                    IconButton(
                        onClick = { months.getOrNull(index - 1)?.let(onSelectMonth) },
                        enabled = index > 0,
                        modifier = Modifier.size(AidenUi.MinimumTouchTarget)
                    ) {
                        Icon(
                            Icons.Default.ChevronLeft,
                            contentDescription = stringResource(R.string.usage_month_previous_cd),
                            tint = if (index > 0) palette.foreground else palette.secondary.copy(alpha = .4f)
                        )
                    }
                    AnimatedContent(
                        targetState = selectedMonth,
                        transitionSpec = {
                            if (reduceMotion) {
                                EnterTransition.None togetherWith ExitTransition.None
                            } else {
                                val forward = targetState > initialState
                                val slideSpec = AidenMotion.short<androidx.compose.ui.unit.IntOffset>(false)
                                val fadeSpec = AidenMotion.nonSpatial<Float>(false)
                                (slideInHorizontally(slideSpec) { if (forward) it / 4 else -it / 4 } + fadeIn(fadeSpec)) togetherWith
                                    (slideOutHorizontally(slideSpec) { if (forward) -it / 4 else it / 4 } + fadeOut(fadeSpec))
                            }
                        },
                        contentAlignment = Alignment.Center,
                        label = "usage_month_title",
                        modifier = Modifier.weight(1f)
                    ) { month ->
                        Column(horizontalAlignment = Alignment.CenterHorizontally) {
                            Text(
                                text = aidenUsageMonthLabel(month, locale),
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = palette.foreground
                            )
                            if (aidenUsageIsCurrentMonth(month, now)) {
                                Surface(
                                    color = palette.accent.copy(alpha = .12f),
                                    shape = RoundedCornerShape(50),
                                    modifier = Modifier.padding(top = 4.dp)
                                ) {
                                    Text(
                                        stringResource(R.string.usage_month_current_badge),
                                        style = MaterialTheme.typography.labelSmall,
                                        fontWeight = FontWeight.SemiBold,
                                        color = palette.accentText,
                                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 3.dp)
                                    )
                                }
                            }
                        }
                    }
                    IconButton(
                        onClick = { months.getOrNull(index + 1)?.let(onSelectMonth) },
                        enabled = index < months.lastIndex,
                        modifier = Modifier.size(AidenUi.MinimumTouchTarget)
                    ) {
                        Icon(
                            Icons.Default.ChevronRight,
                            contentDescription = stringResource(R.string.usage_month_next_cd),
                            tint = if (index < months.lastIndex) palette.foreground else palette.secondary.copy(alpha = .4f)
                        )
                    }
                }
                HorizontalDivider(color = palette.secondary.copy(alpha = .18f))
                AnimatedContent(
                    targetState = selectedMonth,
                    transitionSpec = {
                        if (reduceMotion) {
                            EnterTransition.None togetherWith ExitTransition.None
                        } else {
                            val forward = targetState > initialState
                            val slideSpec = AidenMotion.short<androidx.compose.ui.unit.IntOffset>(false)
                            val fadeSpec = AidenMotion.nonSpatial<Float>(false)
                            (slideInHorizontally(slideSpec) { if (forward) it / 8 else -it / 8 } + fadeIn(fadeSpec)) togetherWith
                                (slideOutHorizontally(slideSpec) { if (forward) -it / 8 else it / 8 } + fadeOut(fadeSpec))
                        }
                    },
                    label = "usage_month_metrics"
                ) { month ->
                    val monthTotals = remember(summary, month) { aidenUsageMonthTotals(summary, month) }
                    Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
                        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), modifier = Modifier.fillMaxWidth()) {
                            Column(Modifier.weight(1f)) {
                                Text(
                                    text = integer.format(monthTotals.requests),
                                    style = MaterialTheme.typography.titleLarge,
                                    fontWeight = FontWeight.Bold,
                                    color = palette.foreground
                                )
                                Text(stringResource(R.string.usage_requests), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                            }
                            Column(Modifier.weight(1f)) {
                                Text(
                                    text = integer.format(monthTotals.tokens.total),
                                    style = MaterialTheme.typography.titleLarge,
                                    fontWeight = FontWeight.Bold,
                                    color = palette.foreground
                                )
                                Text(stringResource(R.string.usage_total_tokens), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                            }
                            if (aidenUsageShouldShowCostUsd(monthTotals.hostedCostUsd)) {
                                Column(Modifier.weight(1f)) {
                                    Text(
                                        text = aidenUsageFormattedCost(monthTotals.hostedCostUsd, locale),
                                        style = MaterialTheme.typography.titleLarge,
                                        fontWeight = FontWeight.Bold,
                                        color = palette.foreground
                                    )
                                    Text(stringResource(R.string.usage_hosted_cost), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                                }
                            }
                        }
                        AidenUsageTokenBar(monthTotals.tokens)
                        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                            AidenUsageTokenKind.entries.forEach { kind ->
                                AidenUsageValueRow(
                                    stringResource(kind.label),
                                    integer.format(aidenUsageTokenCount(monthTotals.tokens, kind)),
                                    aidenUsageTokenColor(kind, palette)
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenUsageHeroCard(
    overview: AidenUsageOverview,
    readings: List<AidenUsageHostReading>,
    selectedDate: String?,
    onSelectDate: (String) -> Unit,
    selectedDay: AidenUsageHeatmapDay?
) {
    val palette = AidenTheme.palette
    val locale = Locale.getDefault()
    val integer = remember(locale) { NumberFormat.getIntegerInstance(locale) }
    val maximumDailyTokens = remember(overview.days) { (overview.days.maxOfOrNull { it.tokens } ?: 0).coerceAtLeast(1) }
    val windowPhrase = stringResource(
        if (overview.window == AidenUsageWindow.MONTH) R.string.usage_window_this_month else R.string.usage_window_last_30_days
    )
    val emptyPillLabel = stringResource(
        if (overview.window == AidenUsageWindow.MONTH) R.string.usage_this_month else R.string.usage_last_30_days
    )
    val totalTokensDescription = stringResource(R.string.usage_total_tokens_cd, integer.format(overview.totalTokens))
    val footer = aidenUsageHeroFooter(
        readings = readings,
        overview = overview,
        locale = locale,
        savedFormat = stringResource(R.string.usage_hero_saved),
        leftFormat = stringResource(R.string.usage_hero_not_counted),
        hostedOne = stringResource(R.string.usage_hero_unpriced_one),
        hostedManyFormat = stringResource(R.string.usage_hero_unpriced_many),
        andFormat = stringResource(R.string.usage_list_and)
    )
    val dailyTotalsLabel = stringResource(R.string.usage_daily_totals)
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(
            stringResource(R.string.usage_token_activity),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary,
            modifier = Modifier.padding(start = 4.dp)
        )
        Surface(color = palette.raised, shape = MaterialTheme.shapes.extraLarge, modifier = Modifier.fillMaxWidth()) {
            Column(Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            text = stringResource(R.string.usage_tokens_caption, windowPhrase),
                            style = MaterialTheme.typography.bodyMedium,
                            color = palette.secondary
                        )
                        Text(
                            text = if (overview.totalTokens == 0 && overview.isPlaceholder) "—" else aidenUsageCompactTokenCount(overview.totalTokens, locale),
                            style = MaterialTheme.typography.headlineMedium,
                            fontWeight = FontWeight.Bold,
                            color = palette.foreground,
                            modifier = Modifier.semantics { contentDescription = totalTokensDescription }
                        )
                    }
                    Spacer(Modifier.width(12.dp))
                    AidenUsageInspectionPill(selectedDay, emptyPillLabel)
                }
                Column(
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.semantics { contentDescription = dailyTotalsLabel }
                ) {
                    AidenUsageHeatmap(
                        days = overview.days,
                        maximumTokens = maximumDailyTokens,
                        selectedDate = selectedDate,
                        onSelect = onSelectDate
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text(stringResource(R.string.usage_legend_less), style = MaterialTheme.typography.labelSmall, color = palette.secondary)
                        repeat(5) { level ->
                            Box(Modifier.size(12.dp).background(aidenUsageActivityColor(level, palette.accent, palette.sidebar), MaterialTheme.shapes.extraSmall))
                        }
                        Text(stringResource(R.string.usage_legend_more), style = MaterialTheme.typography.labelSmall, color = palette.secondary)
                    }
                }
                if (overview.showsCost) {
                    HorizontalDivider(color = palette.secondary.copy(alpha = .18f))
                    AidenUsageInsightRow(
                        stringResource(R.string.usage_hosted_cost),
                        overview.formattedCost(locale)
                    )
                }
            }
        }
        if (footer != null) {
            Text(
                text = footer,
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                modifier = Modifier.padding(horizontal = 4.dp)
            )
        }
    }
}

@Composable
private fun AidenUsageModelsSection(
    overview: AidenUsageOverview,
    providers: List<AidenProvider>,
    integer: NumberFormat
) {
    val palette = AidenTheme.palette
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(
            stringResource(R.string.usage_most_used_models),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary,
            modifier = Modifier.padding(start = 4.dp)
        )
        Surface(color = palette.raised, shape = MaterialTheme.shapes.extraLarge, modifier = Modifier.fillMaxWidth()) {
            if (overview.isPlaceholder) {
                Column(Modifier.padding(horizontal = 18.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    repeat(AidenUsageOverview.TOP_MODEL_COUNT) { index ->
                        AidenSkeletonBlock(width = if (index == 0) 150.dp else if (index == 1) 120.dp else 96.dp, height = 16.dp)
                    }
                }
            } else if (overview.models.isEmpty()) {
                Text(
                    text = stringResource(
                        if (overview.window == AidenUsageWindow.MONTH) R.string.usage_no_runs_month else R.string.usage_no_runs_30d
                    ),
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary,
                    modifier = Modifier.padding(18.dp)
                )
            } else {
                Column(Modifier.padding(horizontal = 18.dp)) {
                    overview.models.forEachIndexed { index, model ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.fillMaxWidth().padding(vertical = 14.dp)
                                .semantics(mergeDescendants = true) {}
                        ) {
                            val provider = providers.firstOrNull { it.id == model.providerId }
                            Surface(color = palette.sidebar, shape = MaterialTheme.shapes.small, modifier = Modifier.size(34.dp)) {
                                Box(contentAlignment = Alignment.Center) {
                                    AidenProviderIcon(
                                        providerId = model.providerId ?: model.detail.orEmpty(),
                                        providerLabel = model.providerLabel ?: model.detail.orEmpty(),
                                        modelId = model.modelId ?: model.id,
                                        artwork = provider?.artwork,
                                        size = 20.dp
                                    )
                                }
                            }
                            Spacer(Modifier.width(12.dp))
                            Column(Modifier.weight(1f)) {
                                Text(model.label, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, color = palette.foreground, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                val subtitle = if (model.local) {
                                    stringResource(R.string.usage_provider_local, model.providerLabel ?: model.label)
                                } else {
                                    model.detail
                                }
                                subtitle?.let { detail ->
                                    Text(detail, style = MaterialTheme.typography.labelSmall, color = palette.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                }
                            }
                            Spacer(Modifier.width(8.dp))
                            Text(
                                if (model.requests == 1) stringResource(R.string.usage_run_one)
                                else stringResource(R.string.usage_model_runs, integer.format(model.requests)),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary
                            )
                        }
                        if (index < overview.models.lastIndex) AidenUsageDivider()
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenUsageComputersSection(
    readings: List<AidenUsageHostReading>,
    onSelectComputer: ((String) -> Unit)? = null
) {
    val palette = AidenTheme.palette
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(
            stringResource(R.string.usage_computers),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary,
            modifier = Modifier.padding(start = 4.dp)
        )
        Surface(color = palette.raised, shape = MaterialTheme.shapes.extraLarge, modifier = Modifier.fillMaxWidth()) {
            Column(Modifier.padding(horizontal = 18.dp)) {
                readings.forEachIndexed { index, reading ->
                    val narrowCd = stringResource(R.string.usage_computer_narrow_cd, reading.name)
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = AidenUi.MinimumTouchTarget)
                            .then(
                                if (onSelectComputer != null) {
                                    Modifier.clickable(
                                        role = Role.Button,
                                        onClickLabel = narrowCd,
                                        onClick = { onSelectComputer(reading.instanceId) }
                                    )
                                } else {
                                    Modifier
                                }
                            )
                            .padding(vertical = 14.dp)
                            .semantics(mergeDescendants = true) {}
                    ) {
                        Column(Modifier.weight(1f)) {
                            Text(reading.name, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, color = palette.foreground)
                            reading.statusRes?.let { status ->
                                Text(stringResource(status), style = MaterialTheme.typography.labelSmall, color = palette.secondary)
                            }
                        }
                        if (reading.isCounted) {
                            Text(
                                aidenUsageCompactTokenCount(reading.summary?.totals?.tokens?.total ?: 0),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary
                            )
                        }
                    }
                    if (index < readings.lastIndex) AidenUsageDivider()
                }
            }
        }
        Text(
            stringResource(R.string.usage_computers_footer),
            style = MaterialTheme.typography.bodySmall,
            color = palette.secondary,
            modifier = Modifier.padding(horizontal = 4.dp)
        )
    }
}

@Composable
private fun AidenUsageDetailsCard(summary: AidenUsageSummary, overview: AidenUsageOverview, integer: NumberFormat) {
    val palette = AidenTheme.palette
    val locale = Locale.getDefault()
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        AidenUsageSection(stringResource(R.string.usage_overview_section)) {
            AidenUsageOverviewRow(
                first = AidenUsageOverviewMetric(Icons.Default.Bolt, integer.format(summary.totals.requests), stringResource(R.string.usage_requests)),
                second = AidenUsageOverviewMetric(Icons.Default.CalendarMonth, integer.format(summary.totals.activeDays), stringResource(R.string.usage_active_days))
            )
            AidenUsageOverviewRow(
                first = AidenUsageOverviewMetric(Icons.Default.LocalFireDepartment, aidenUsageDayCount(summary.totals.currentStreak), stringResource(R.string.usage_current_streak)),
                second = AidenUsageOverviewMetric(Icons.Default.EmojiEvents, aidenUsageDayCount(summary.totals.longestStreak), stringResource(R.string.usage_longest_streak))
            )
        }
        AidenUsageSection(stringResource(R.string.usage_activity_insights)) {
            Surface(color = palette.raised, shape = MaterialTheme.shapes.extraLarge, modifier = Modifier.fillMaxWidth()) {
                Column(modifier = Modifier.padding(horizontal = 18.dp)) {
                    AidenUsageInsightRow(
                        stringResource(R.string.usage_completed_requests),
                        NumberFormat.getPercentInstance(locale).format(aidenUsageRatio(summary.totals.completedRequests, summary.totals.requests))
                    )
                    AidenUsageDivider()
                    AidenUsageInsightRow(
                        stringResource(R.string.usage_local_model_share),
                        NumberFormat.getPercentInstance(locale).format(aidenUsageRatio(summary.totals.localRequests, summary.totals.requests))
                    )
                    AidenUsageDivider()
                    AidenUsageInsightRow(stringResource(R.string.usage_failed_requests), integer.format(summary.totals.failedRequests))
                    if (aidenUsageShouldShowCostUsd(summary.totals.hostedCostUsd)) {
                        AidenUsageDivider()
                        AidenUsageInsightRow(stringResource(R.string.usage_hosted_cost), summary.totals.hostedCostSummary)
                    }
                }
            }
        }
        if (overview.days.isNotEmpty()) {
            AidenUsageSection(stringResource(R.string.usage_daily_totals)) {
                Surface(color = palette.raised, shape = MaterialTheme.shapes.extraLarge, modifier = Modifier.fillMaxWidth()) {
                    Column(Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        AidenUsageTokenBar(summary.totals.tokens)
                        AidenUsageTokenKind.entries.forEach { kind ->
                            AidenUsageValueRow(
                                stringResource(kind.label),
                                integer.format(aidenUsageTokenCount(summary.totals.tokens, kind)),
                                aidenUsageTokenColor(kind, palette)
                            )
                        }
                        AidenUsageInsightRow(
                            stringResource(R.string.usage_total_tokens_cd, integer.format(summary.totals.tokens.total)),
                            stringResource(if (overview.window == AidenUsageWindow.MONTH) R.string.usage_window_this_month else R.string.usage_window_last_30_days)
                        )
                    }
                }
            }
        }
    }
}

private data class AidenUsageOverviewMetric(
    val icon: ImageVector,
    val value: String,
    val label: String
)

@Composable
private fun AidenUsageOverviewRow(first: AidenUsageOverviewMetric, second: AidenUsageOverviewMetric) {
    val singleColumn = LocalDensity.current.fontScale >= 1.4f
    if (singleColumn) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            AidenUsageOverviewCard(first, Modifier.fillMaxWidth())
            AidenUsageOverviewCard(second, Modifier.fillMaxWidth())
        }
    } else {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), modifier = Modifier.fillMaxWidth()) {
            AidenUsageOverviewCard(first, Modifier.weight(1f))
            AidenUsageOverviewCard(second, Modifier.weight(1f))
        }
    }
}

@Composable
private fun AidenUsageOverviewCard(metric: AidenUsageOverviewMetric, modifier: Modifier) {
    val palette = AidenTheme.palette
    val metricDescription = stringResource(R.string.usage_metric_cd, metric.value, metric.label)
    Surface(color = palette.raised, shape = MaterialTheme.shapes.large, modifier = modifier) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.heightIn(min = 96.dp).padding(16.dp)
                .semantics(mergeDescendants = true) { contentDescription = metricDescription }
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier.size(28.dp).background(palette.accent.copy(alpha = .12f), MaterialTheme.shapes.small)
            ) {
                Icon(metric.icon, null, tint = palette.accent, modifier = Modifier.size(16.dp))
            }
            Column {
                Text(metric.value, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold, color = palette.foreground, maxLines = 1)
                Text(metric.label, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
            }
        }
    }
}

@Composable
private fun AidenUsageSection(title: String, content: @Composable () -> Unit) {
    val palette = AidenTheme.palette
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(title, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold, color = palette.secondary, modifier = Modifier.padding(start = 4.dp))
        content()
    }
}

@Composable
private fun AidenUsageInspectionPill(selectedDay: AidenUsageHeatmapDay?, emptyLabel: String) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val inspecting = selectedDay != null
    val fill by animateColorAsState(
        targetValue = if (inspecting) palette.accent.copy(alpha = .12f) else palette.sidebar,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "UsagePillFill"
    )
    val ink by animateColorAsState(
        targetValue = if (inspecting) palette.accentText else palette.secondary,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "UsagePillInk"
    )
    val tokenOne = stringResource(R.string.usage_token_one)
    val tokenMany = stringResource(R.string.usage_token_many)
    val inspectionLabel = aidenUsageDayInspectionLabel(
        selectedDay,
        emptyLabel = emptyLabel,
        oneToken = tokenOne,
        manyTokens = tokenMany
    )
    Surface(
        color = fill,
        shape = RoundedCornerShape(50),
        modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }
    ) {
        AnimatedContent(
            targetState = inspectionLabel,
            transitionSpec = {
                fadeIn(AidenMotion.nonSpatial(reduceMotion)) togetherWith
                    fadeOut(AidenMotion.nonSpatial(reduceMotion)) using
                    SizeTransform(clip = false) { _, _ -> AidenMotion.spatial(reduceMotion) }
            },
            contentAlignment = Alignment.CenterEnd,
            label = "UsagePillLabel"
        ) { label ->
            Text(
                label,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = if (inspecting) FontWeight.SemiBold else FontWeight.Normal,
                color = ink,
                maxLines = 1,
                modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp)
            )
        }
    }
}

/** Days in a Monday-first seven-column calendar grid, with leading and trailing empty slots. */
internal fun aidenUsageHeatmapWeeks(days: List<AidenUsageHeatmapDay>): List<List<AidenUsageHeatmapDay?>> {
    if (days.isEmpty()) return emptyList()
    val leading = days.firstOrNull()?.date?.let { key ->
        try {
            LocalDate.parse(key).dayOfWeek.value - 1
        } catch (_: DateTimeParseException) {
            0
        }
    } ?: 0
    val cells = ArrayList<AidenUsageHeatmapDay?>(days.size + leading)
    repeat(leading.coerceIn(0, 6)) { cells += null }
    cells += days
    while (cells.size % 7 != 0) cells += null
    return cells.chunked(7)
}

@Composable
private fun AidenUsageHeatmap(
    days: List<AidenUsageHeatmapDay>,
    maximumTokens: Int,
    selectedDate: String?,
    onSelect: (String) -> Unit
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        aidenUsageHeatmapWeeks(days).forEach { week ->
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                week.forEach { day ->
                    if (day == null) {
                        Spacer(Modifier.weight(1f).heightIn(min = AidenUi.MinimumTouchTarget))
                    } else {
                        val normalized = (day.tokens.toDouble() / maximumTokens.toDouble()).coerceIn(0.0, 1.0)
                        val color = if (day.tokens <= 0) palette.sidebar else palette.accent.copy(alpha = (.22 + .78 * sqrt(normalized)).toFloat())
                        val selected = day.date == selectedDate
                        val roundness by animateFloatAsState(
                            targetValue = if (selected) 1f else 0f,
                            animationSpec = AidenMotion.spatial(reduceMotion),
                            label = "UsageCellRoundness"
                        )
                        val shape = RoundedCornerShape(AidenUsageCellCorner(roundness))
                        val cellDescription = pluralStringResource(R.plurals.usage_day_tokens_cd, day.tokens, day.date, day.tokens)
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .heightIn(min = AidenUi.MinimumTouchTarget)
                                .selectable(selected = selected, role = Role.Button, onClick = { onSelect(day.date) })
                                .semantics { contentDescription = cellDescription }
                        ) {
                            Box(
                                Modifier
                                    .widthIn(max = AidenUi.MinimumTouchTarget)
                                    .fillMaxWidth()
                                    .aspectRatio(1f)
                                    .clip(shape)
                                    .background(color)
                            )
                        }
                    }
                }
            }
        }
    }
}

/** Heatmap cell corner that eases from a 5.dp squircle (0) to a full circle (1). */
private data class AidenUsageCellCorner(val roundness: Float) : CornerSize {
    override fun toPx(shapeSize: Size, density: Density): Float {
        val resting = with(density) { 5.dp.toPx() }
        val circle = shapeSize.minDimension / 2f
        return resting + (circle - resting) * roundness.coerceIn(0f, 1f)
    }
}

@Composable
private fun AidenUsageTokenBar(tokens: AidenUsageTokens) {
    val palette = AidenTheme.palette
    val segments = remember(tokens) { aidenUsageTokenSegments(tokens) }
    Row(
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        modifier = Modifier
            .fillMaxWidth()
            .height(8.dp)
            .semantics { hideFromAccessibility() }
    ) {
        if (segments.isEmpty()) {
            Box(Modifier.fillMaxSize().background(palette.sidebar, MaterialTheme.shapes.extraSmall))
        } else {
            segments.forEach { segment ->
                Box(
                    Modifier
                        .weight(segment.fraction.coerceAtLeast(0.02f))
                        .fillMaxHeight()
                        .background(aidenUsageTokenColor(segment.kind, palette), MaterialTheme.shapes.extraSmall)
                )
            }
        }
    }
}

private fun aidenUsageTokenColor(kind: AidenUsageTokenKind, palette: AidenPalette): Color = when (kind) {
    AidenUsageTokenKind.INPUT -> palette.accent
    AidenUsageTokenKind.OUTPUT -> palette.success
    AidenUsageTokenKind.REASONING -> palette.warning
    AidenUsageTokenKind.CACHE_READ -> palette.secondary
}

private fun aidenUsageActivityColor(level: Int, accent: Color, inactive: Color): Color =
    if (level <= 0) inactive else accent.copy(alpha = (.18 + level * .205).toFloat().coerceAtMost(1f))

@Composable
private fun aidenUsageDayCount(value: Int): String = pluralStringResource(R.plurals.usage_day_count, value, value)

@Composable
private fun AidenUsageValueRow(label: String, value: String, color: Color) {
    val palette = AidenTheme.palette
    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth().semantics(mergeDescendants = true) {}) {
        Box(Modifier.size(8.dp).background(color, RoundedCornerShape(50)))
        Spacer(Modifier.width(10.dp))
        Text(label, style = MaterialTheme.typography.bodySmall, color = palette.foreground, modifier = Modifier.weight(1f))
        Text(value, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
    }
}

@Composable
private fun AidenUsageInsightRow(label: String, value: String) {
    val palette = AidenTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(vertical = 14.dp).semantics(mergeDescendants = true) {}
    ) {
        Text(label, style = MaterialTheme.typography.bodyMedium, color = palette.foreground, modifier = Modifier.weight(1f))
        Spacer(Modifier.width(12.dp))
        Text(value, style = MaterialTheme.typography.bodyMedium, color = palette.secondary)
    }
}

@Composable
private fun AidenUsageDivider() {
    val palette = AidenTheme.palette
    HorizontalDivider(color = palette.secondary.copy(alpha = .18f))
}

// --- Loading states for the Usage page -------------------------------------------------------

/** Whether this installation's usage can be read; a pairing without `server:read` never shares it. */
internal fun aidenUsageChooseWindow(
    installation: AidenInstallation?,
    server: AidenServer?,
    cachedSummary: AidenUsageSummary?
): AidenUsageWindow {
    if (installation != null && !installation.hasNegotiatedAccess(AidenRemoteCapability.SERVER_READ)) {
        return AidenUsageWindow.LAST_30_DAYS
    }
    val live = AidenUsageWindow.supportsMonth(server)
    if (live != null) return AidenUsageWindow.pick(listOf(live))
    return if (cachedSummary?.range == AidenUsageWindow.MONTH.range) AidenUsageWindow.MONTH else AidenUsageWindow.LAST_30_DAYS
}

/** The hero's footer: saved figures, computers left out, and unpriced hosted runs. */
fun aidenUsageHeroFooter(
    readings: List<AidenUsageHostReading>,
    overview: AidenUsageOverview,
    locale: Locale = Locale.getDefault(),
    savedFormat: String = "Last saved figures from %1\$s.",
    leftFormat: String = "%1\$s not counted yet.",
    hostedOne: String = "1 hosted run has no listed price and isn’t in the cost.",
    hostedManyFormat: String = "%1\$s hosted runs have no listed price and aren’t in the cost.",
    andFormat: String = "%1\$s and %2\$s"
): String? {
    val saved = readings.filter { it.showsSavedFigures }.map { it.name }
    val left = readings.filter { !it.isCounted && it.phase != AidenUsageHostPhase.LOADING && it.phase != AidenUsageHostPhase.NOT_SHARED }.map { it.name }
    val lines = mutableListOf<String>()
    fun andList(names: List<String>): String = when (names.size) {
        0 -> ""
        1 -> names[0]
        else -> String.format(locale, andFormat, names.dropLast(1).joinToString(", "), names.last())
    }
    if (saved.isNotEmpty()) lines += String.format(locale, savedFormat, andList(saved))
    if (left.isNotEmpty()) lines += String.format(locale, leftFormat, andList(left))
    if (overview.showsCost && overview.unpricedHostedRequests > 0) {
        val count = NumberFormat.getIntegerInstance(locale).format(overview.unpricedHostedRequests)
        lines += if (overview.unpricedHostedRequests == 1) {
            hostedOne
        } else {
            String.format(locale, hostedManyFormat, count)
        }
    }
    return if (lines.isEmpty()) null else lines.joinToString(" ")
}

/** The By Bot section's spend loader, shared by the bottom sheet and the full-screen page. */
@Composable
internal fun rememberAidenUsageBotSection(
    coordinator: AidenRemoteCoordinator?,
    refreshKey: Int = 0
): AidenUsageBotSection {
    if (coordinator == null) return AidenUsageBotSection.Hidden
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val client by coordinator.client.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val installation = installations.firstOrNull { it.id == activeId }
    var savedSpend by remember(installation?.id, installation?.deviceId) { mutableStateOf<List<AidenUsageBotSpend>?>(null) }
    var section by remember(installation?.id, installation?.deviceId) { mutableStateOf<AidenUsageBotSection>(AidenUsageBotSection.Hidden) }

    LaunchedEffect(client, installation?.id, installation?.deviceId, serverInfo, connectionState, refreshKey) {
        val inst = installation ?: run {
            savedSpend = null
            section = AidenUsageBotSection.Hidden
            return@LaunchedEffect
        }
        val offered = aidenUsageBotSpendingOffered(inst, serverInfo)
        if (offered == false) {
            savedSpend = null
            section = AidenUsageBotSection.Hidden
            return@LaunchedEffect
        }
        fun savedSection(): AidenUsageBotSection =
            if (savedSpend == null) AidenUsageBotSection.Hidden
            else AidenUsageBotSection.make(
                listOf(AidenUsageBotMachineSpend(inst.instanceId, inst.name, savedSpend.orEmpty(), isSaved = true)),
                isLoading = false
            )
        if (savedSpend == null) {
            val cached = withContext(Dispatchers.IO) {
                AidenUsageBotSpendCache.load(coordinator.readSnapshotCache, inst.instanceId, inst.deviceId)
            }
            if (coordinator.activeInstanceId != inst.instanceId) return@LaunchedEffect
            if (savedSpend == null) savedSpend = cached
        }
        val cl = client
        val requestInstance = coordinator.activeInstanceId
        if (offered == null || cl == null || connectionState != AidenConnectionState.CONNECTED || requestInstance != inst.instanceId) {
            val saved = savedSection()
            section = if (saved is AidenUsageBotSection.Rows) saved else AidenUsageBotSection.Hidden
            return@LaunchedEffect
        }
        section = if (savedSpend != null) {
            val saved = savedSection()
            if (saved is AidenUsageBotSection.Rows) saved else AidenUsageBotSection.Loading
        } else {
            AidenUsageBotSection.Loading
        }
        try {
            val pair = coroutineScope {
                val spending = async { cl.botSpending() }
                val bots = async {
                    try {
                        cl.bots().bots
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        null
                    }
                }
                spending.await() to bots.await()
            }
            if (!coordinator.holdsReadAuthority(cl, requestInstance)) return@LaunchedEffect
            val fetchedBots = pair.second
            val cachedBots = coordinator.botCache.botList.value?.bots.orEmpty()
            if (fetchedBots == null && cachedBots.isEmpty() && pair.first.bots.isNotEmpty()) {
                val saved = savedSection()
                section = if (saved is AidenUsageBotSection.Rows) saved else AidenUsageBotSection.Hidden
                return@LaunchedEffect
            }
            val bots = fetchedBots ?: cachedBots
            val named = AidenUsageBotSpend.named(pair.first, bots)
            savedSpend = named
            section = AidenUsageBotSection.make(
                listOf(AidenUsageBotMachineSpend(inst.instanceId, inst.name, named, isSaved = false)),
                isLoading = false
            )
            withContext(Dispatchers.IO) {
                AidenUsageBotSpendCache.storeIfCurrent(coordinator, cl, requestInstance, inst.deviceId, named)
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (!coordinator.holdsReadAuthority(cl, requestInstance)) return@LaunchedEffect
            val server = e as? AidenRemoteClientException.Server
            if (server?.isCredentialRevoked == true) {
                savedSpend = null
                section = AidenUsageBotSection.Hidden
                coordinator.removeInstallation(inst.id)
                return@LaunchedEffect
            }
            if (server?.statusCode == 404 || server?.body?.code == AidenRemoteErrorCode.NOT_FOUND) {
                savedSpend = null
                section = AidenUsageBotSection.Hidden
            } else {
                val saved = savedSection()
                section = if (saved is AidenUsageBotSection.Rows) saved else AidenUsageBotSection.Hidden
            }
        }
    }
    return section
}
