package sbtbiswas.AidenOnTheGo.features.workspaces

import androidx.annotation.StringRes
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenUsageDay
import sbtbiswas.AidenOnTheGo.models.AidenUsageModel
import sbtbiswas.AidenOnTheGo.models.AidenUsageSummary
import sbtbiswas.AidenOnTheGo.models.AidenUsageTokens
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import java.text.DecimalFormat
import java.text.DecimalFormatSymbols
import java.text.NumberFormat
import java.time.DateTimeException
import java.time.Duration
import java.time.Instant
import java.time.LocalDate
import java.time.YearMonth
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeParseException
import java.util.Currency
import java.util.Locale
import kotlin.math.abs
import kotlin.math.max

/**
 * The span the Usage page reads. A computer that answers `GET /server` with its `host`
 * (revision 71) can give its own calendar month so far; an older one gives the last 30
 * days only. Every computer in scope is asked for the same span, so a month is never
 * added to 30 days.
 */
enum class AidenUsageWindow(val range: String) {
    MONTH("month"),
    LAST_30_DAYS("30d");

    companion object {
        /** This month when every computer whose answer is known can give it, else 30 days. */
        fun pick(support: List<Boolean?>): AidenUsageWindow {
            val known = support.filterNotNull()
            return if (known.isNotEmpty() && known.all { it }) MONTH else LAST_30_DAYS
        }

        /** Whether this answer to `GET /server` can give the month; null when there is no answer. */
        fun supportsMonth(server: AidenServer?): Boolean? = server?.let { it.host != null }

        /**
         * A host that turns `range=month` down answers `400 invalid_request` (and nothing
         * else does); the page then asks it for 30 days instead.
         */
        fun refusesMonth(error: Throwable?): Boolean {
            val server = error as? AidenRemoteClientException.Server ?: return false
            return server.statusCode == 400 && server.isDecodedEnvelope &&
                server.body.code == AidenRemoteErrorCode.INVALID_REQUEST
        }
    }
}

/** One computer's part of the Usage page: where its figures stand and what it gave. */
enum class AidenUsageHostPhase {
    LOADING,
    ANSWERED,
    OFFLINE,
    FAILED,
    NOT_SHARED
}

data class AidenUsageHostReading(
    val instanceId: String,
    val name: String,
    val phase: AidenUsageHostPhase,
    val summary: AidenUsageSummary?
) {
    /** True when its figures go into the totals; a computer with none is never counted as zero. */
    val isCounted: Boolean
        get() = phase != AidenUsageHostPhase.NOT_SHARED && summary != null

    /** True when the figures shown are the last ones it gave because it can't answer this time. */
    val showsSavedFigures: Boolean
        get() = isCounted && (phase == AidenUsageHostPhase.OFFLINE || phase == AidenUsageHostPhase.FAILED)

    /** The line under a computer's name in the Computers list, as a string resource. */
    @get:StringRes
    val statusRes: Int?
        get() = when (phase) {
            AidenUsageHostPhase.ANSWERED -> null
            AidenUsageHostPhase.LOADING -> if (summary != null) R.string.usage_host_updating else R.string.usage_host_loading
            AidenUsageHostPhase.OFFLINE -> if (summary != null) R.string.usage_host_offline_saved else R.string.usage_host_offline_not_counted
            AidenUsageHostPhase.FAILED -> if (summary != null) R.string.usage_host_failed_saved else R.string.usage_host_failed_not_counted
            AidenUsageHostPhase.NOT_SHARED -> R.string.usage_host_not_shared
        }

    /** English fallback for the line under a computer's name in the Computers list. */
    val statusText: String?
        get() = when (phase) {
            AidenUsageHostPhase.ANSWERED -> null
            AidenUsageHostPhase.LOADING -> if (summary != null) "Updating" else "Loading"
            AidenUsageHostPhase.OFFLINE -> if (summary != null) "Offline · Last saved figures" else "Offline · Not counted"
            AidenUsageHostPhase.FAILED -> if (summary != null) "Didn’t answer · Last saved figures" else "Didn’t answer · Not counted"
            AidenUsageHostPhase.NOT_SHARED -> "Doesn’t share usage"
        }

    companion object {
        /**
         * Over the month, a saved summary from an earlier month (from a computer that hasn't
         * answered since it ended) is left out. A computer that answered this time is in its own
         * month, even one a time zone behind the others on the first.
         */
        fun currentMonthOnly(readings: List<AidenUsageHostReading>, window: AidenUsageWindow): List<AidenUsageHostReading> {
            if (window != AidenUsageWindow.MONTH) return readings
            val month = readings.mapNotNull { it.summary?.startDate?.take(7) }.maxOrNull() ?: return readings
            return readings.map { reading ->
                val summary = reading.summary
                if (reading.phase == AidenUsageHostPhase.ANSWERED || summary == null || summary.startDate.take(7) >= month) {
                    reading
                } else {
                    reading.copy(summary = null)
                }
            }
        }
    }
}

/** One model across every counted computer. */
data class AidenUsageModelRow(
    val id: String,
    val label: String,
    /** Where it ran (its provider, or that it ran locally), given only when another row shares its name. */
    val detail: String?,
    val requests: Int,
    val providerId: String? = null,
    val providerLabel: String? = null,
    val modelId: String? = null,
    val local: Boolean = false
)

/** The Usage page's figures: every counted computer's own usage added up. */
data class AidenUsageOverview(
    val window: AidenUsageWindow,
    val totalTokens: Int,
    val totalRequests: Int,
    val days: List<AidenUsageHeatmapDay>,
    val hostedCostUsd: Double,
    val unpricedHostedRequests: Int,
    val models: List<AidenUsageModelRow>,
    val isPlaceholder: Boolean,
    val hasFigures: Boolean
) {
    companion object {
        const val DAY_COUNT = 30
        const val TOP_MODEL_COUNT = 3

        fun make(
            readings: List<AidenUsageHostReading>,
            window: AidenUsageWindow = AidenUsageWindow.LAST_30_DAYS,
            localFormat: String = "%1\$s · Local"
        ): AidenUsageOverview {
            val current = AidenUsageHostReading.currentMonthOnly(readings, window)
            val summaries = current.filter { it.isCounted }.mapNotNull { it.summary }
            val days = aidenUsageHeatmapDays(merging = summaries, count = aidenUsageDayCount(window, summaries))
            // A saved summary that ended before the window adds nothing to it. Runs aren't kept
            // per model per day, so one that reaches into the window counts whole.
            val inWindow = days.firstOrNull()?.let { first -> summaries.filter { it.endDate >= first.date } } ?: summaries
            val totalTokens = if (days.isEmpty()) {
                summaries.sumOf { it.totals.tokens.total }
            } else {
                days.sumOf { it.tokens }
            }
            val totalRequests = inWindow.sumOf { it.totals.requests }

            data class ModelAggregate(val model: AidenUsageModel, val requests: Int)
            val requestsByModel = LinkedHashMap<String, ModelAggregate>()
            for (model in inWindow.flatMap { it.models }) {
                val previous = requestsByModel[model.id]
                requestsByModel[model.id] = ModelAggregate(previous?.model ?: model, (previous?.requests ?: 0) + model.requests)
            }
            val top = requestsByModel.values
                .filter { it.requests > 0 }
                .sortedWith(compareByDescending<ModelAggregate> { it.requests }.thenBy { it.model.modelLabel })
                .take(TOP_MODEL_COUNT)
            val sharedNames = top.groupBy { it.model.modelLabel }.filterValues { it.size > 1 }
            val models = top.map { entry ->
                AidenUsageModelRow(
                    id = entry.model.id,
                    label = entry.model.modelLabel,
                    detail = if (sharedNames[entry.model.modelLabel] == null) null else aidenUsageModelPlace(entry.model, localFormat),
                    requests = entry.requests,
                    providerId = entry.model.providerId,
                    providerLabel = entry.model.providerLabel,
                    modelId = entry.model.modelId,
                    local = entry.model.local
                )
            }
            return AidenUsageOverview(
                window = window,
                totalTokens = totalTokens,
                totalRequests = totalRequests,
                days = days,
                hostedCostUsd = inWindow.sumOf { it.totals.hostedCostUsd },
                unpricedHostedRequests = inWindow.sumOf { it.totals.unpricedHostedRequests },
                models = models,
                isPlaceholder = summaries.isEmpty() && current.any { it.phase == AidenUsageHostPhase.LOADING },
                hasFigures = summaries.isNotEmpty()
            )
        }

        private fun aidenUsageModelPlace(model: AidenUsageModel, localFormat: String): String =
            if (model.local) String.format(Locale.getDefault(), localFormat, model.providerLabel) else model.providerLabel
    }

    /** Hosted cost shows as a row under the tokens only when it reads as something: never "$0.00". */
    val showsCost: Boolean get() = aidenUsageShowsCost(window, hostedCostUsd)

    /** The hosted cost, in dollars, as its row shows it. */
    fun formattedCost(locale: Locale = Locale.getDefault()): String = aidenUsageFormattedCost(hostedCostUsd, locale)

    /** The span as the captions word it. */
    val windowPhrase: String get() = aidenUsageWindowPhrase(window)

    /** What TalkBack reads for the heatmap: active days and the busiest one. */
    val heatmapSummary: String get() = aidenUsageHeatmapSummary(this)
}

/** How many days the heatmap shows: 30, or this month's days so far across every summary. */
fun aidenUsageDayCount(window: AidenUsageWindow, summaries: List<AidenUsageSummary>): Int {
    if (window != AidenUsageWindow.MONTH) return AidenUsageOverview.DAY_COUNT
    val starts = summaries.mapNotNull { aidenUsageLocalDate(it.startDate) }
    val ends = summaries.mapNotNull { aidenUsageLocalDate(it.endDate) }
    val start = starts.minOrNull() ?: return AidenUsageOverview.DAY_COUNT
    val end = ends.maxOrNull() ?: return AidenUsageOverview.DAY_COUNT
    if (start.isAfter(end)) return AidenUsageOverview.DAY_COUNT
    val days = (end.toEpochDay() - start.toEpochDay() + 1).toInt()
    return days.coerceIn(1, 31)
}

/** Tokens are always the large figure; this month's hosted cost shows as a row only from half a cent. */
fun aidenUsageShowsCost(window: AidenUsageWindow, hostedCostUsd: Double): Boolean =
    window == AidenUsageWindow.MONTH && hostedCostUsd >= 0.005

fun aidenUsageFormattedCost(hostedCostUsd: Double, locale: Locale = Locale.getDefault()): String =
    NumberFormat.getCurrencyInstance(locale).apply { currency = Currency.getInstance("USD") }.format(hostedCostUsd)

fun aidenUsageWindowPhrase(
    window: AidenUsageWindow,
    monthPhrase: String = "this month",
    last30Phrase: String = "last 30 days"
): String = if (window == AidenUsageWindow.MONTH) monthPhrase else last30Phrase

/** A token total as the page's large figure: 1.2M, 840K, 0. */
fun aidenUsageCompactTokenCount(value: Int, locale: Locale = Locale.getDefault()): String {
    val magnitude = abs(value.toLong())
    if (magnitude < 1_000L) return NumberFormat.getIntegerInstance(locale).format(value)
    val units = listOf(
        1_000_000_000_000L to "T",
        1_000_000_000L to "B",
        1_000_000L to "M",
        1_000L to "K"
    )
    val (divisor, suffix) = units.first { magnitude >= it.first }
    val scaled = value.toDouble() / divisor.toDouble()
    val symbols = DecimalFormatSymbols(locale)
    val format = DecimalFormat("0.#", symbols)
    return format.format(scaled) + suffix
}

/** True unless a cached month summary ended in a different calendar month than [now]. */
fun aidenUsageSummaryIsCurrentMonth(
    summary: AidenUsageSummary,
    now: Instant = Instant.now(),
    zone: ZoneId = ZoneId.systemDefault()
): Boolean {
    if (summary.range != AidenUsageWindow.MONTH.range) return true
    val end = aidenUsageLocalDate(summary.endDate) ?: return true
    return YearMonth.from(end) == YearMonth.from(now.atZone(zone))
}

/** A day key as it is spoken: "November 26", not its digits. A key that isn't a date stays as it is. */
fun aidenUsageSpokenDay(key: String, locale: Locale = Locale.getDefault()): String {
    val date = aidenUsageLocalDate(key) ?: return key
    val monthName = date.month.getDisplayName(java.time.format.TextStyle.FULL, locale)
    return "$monthName ${date.dayOfMonth}"
}

/** `count` days ending on the newest end date among [summaries], each day's tokens summed. */
fun aidenUsageHeatmapDays(merging: List<AidenUsageSummary>, count: Int): List<AidenUsageHeatmapDay> {
    if (count <= 0) return emptyList()
    val end = merging.mapNotNull { aidenUsageLocalDate(it.endDate) }.maxOrNull() ?: return emptyList()
    val tokensByDate = HashMap<String, Int>()
    for (day in merging.flatMap { it.days }) {
        tokensByDate[day.date] = (tokensByDate[day.date] ?: 0) + day.tokens.total
    }
    return (count - 1 downTo 0).map { offset ->
        val key = end.minusDays(offset.toLong()).toString()
        AidenUsageHeatmapDay(key, tokensByDate[key] ?: 0)
    }
}

/** What TalkBack reads for the heatmap: active days and the busiest one. */
fun aidenUsageHeatmapSummary(
    overview: AidenUsageOverview,
    noActivityMonth: String = "No token activity this month",
    noActivityLastDaysFormat: String = "No token activity in the last %1\$d days",
    activeMonthFormat: String = "Active on %1\$d of %2\$d days this month; busiest %3\$s, %4\$s tokens",
    activeLastDaysFormat: String = "Active on %1\$d of the last %2\$d days; busiest %3\$s, %4\$s tokens",
    locale: Locale = Locale.getDefault()
): String {
    val active = overview.days.filter { it.tokens > 0 }
    val busiest = active.maxByOrNull { it.tokens }
    if (busiest == null) {
        return if (overview.window == AidenUsageWindow.MONTH) {
            noActivityMonth
        } else {
            String.format(locale, noActivityLastDaysFormat, overview.days.size)
        }
    }
    val day = aidenUsageSpokenDay(busiest.date, locale)
    val count = NumberFormat.getIntegerInstance(locale).format(busiest.tokens)
    return if (overview.window == AidenUsageWindow.MONTH) {
        String.format(locale, activeMonthFormat, active.size, overview.days.size, day, count)
    } else {
        String.format(locale, activeLastDaysFormat, active.size, overview.days.size, day, count)
    }
}

/** "4m ago", "2h ago", "3d ago", or "just now". */
fun aidenUsageRelativeAge(
    from: Instant,
    now: Instant,
    justNow: String = "just now",
    minutesAgoFormat: String = "%1\$dm ago",
    hoursAgoFormat: String = "%1\$dh ago",
    daysAgoFormat: String = "%1\$dd ago",
    locale: Locale = Locale.getDefault()
): String {
    val elapsed = max(0L, Duration.between(from, now).seconds)
    if (elapsed < 60L) return justNow
    val minutes = elapsed / 60L
    if (minutes < 60L) return String.format(locale, minutesAgoFormat, minutes)
    val hours = minutes / 60L
    if (hours < 24L) return String.format(locale, hoursAgoFormat, hours)
    return String.format(locale, daysAgoFormat, hours / 24L)
}

// --- Calendar month picker and month breakdown ------------------------------------------------

/** "March 2026" for the month picker's title. */
fun aidenUsageMonthLabel(month: YearMonth, locale: Locale = Locale.getDefault()): String =
    month.format(DateTimeFormatter.ofPattern("MMMM yyyy", locale))

fun aidenUsageCurrentMonth(now: Instant = Instant.now(), zone: ZoneId = ZoneId.systemDefault()): YearMonth =
    YearMonth.from(now.atZone(zone))

fun aidenUsageIsCurrentMonth(month: YearMonth, now: Instant = Instant.now(), zone: ZoneId = ZoneId.systemDefault()): Boolean =
    month == aidenUsageCurrentMonth(now, zone)

/** A summary's totals for one calendar month, from its daily rows. */
data class AidenUsageMonthTotals(
    val month: YearMonth,
    val requests: Int,
    val tokens: AidenUsageTokens,
    val hostedCostUsd: Double,
    val days: List<AidenUsageDay>
)

fun aidenUsageMonthTotals(summary: AidenUsageSummary, month: YearMonth): AidenUsageMonthTotals {
    val prefix = month.toString()
    val days = summary.days
        .filter { it.date.startsWith(prefix) }
        .sortedBy { it.date }
    val dayTokens = days.map { it.tokens }
    val cacheWrite1h = dayTokens.mapNotNull { it.cacheWrite1h }.takeIf { it.isNotEmpty() }?.sum()
    val tokens = AidenUsageTokens(
        input = dayTokens.sumOf { it.input },
        output = dayTokens.sumOf { it.output },
        cacheRead = dayTokens.sumOf { it.cacheRead },
        cacheWrite = dayTokens.sumOf { it.cacheWrite },
        cacheWrite1h = cacheWrite1h,
        reasoning = dayTokens.sumOf { it.reasoning },
        total = dayTokens.sumOf { it.total }
    )
    return AidenUsageMonthTotals(
        month = month,
        requests = days.sumOf { it.requests },
        tokens = tokens,
        hostedCostUsd = days.sumOf { it.hostedCostUsd },
        days = days
    )
}

/** Months the summary has data for, oldest first (its start/end months included). */
fun aidenUsageAvailableMonths(summary: AidenUsageSummary): List<YearMonth> {
    val months = linkedSetOf<YearMonth>()
    months += aidenUsageLocalDate(summary.startDate)?.let { YearMonth.from(it) } ?: return emptyList()
    months += aidenUsageLocalDate(summary.endDate)?.let { YearMonth.from(it) } ?: months.first()
    for (day in summary.days) {
        aidenUsageLocalDate(day.date)?.let { months += YearMonth.from(it) }
    }
    return months.sorted()
}

private fun aidenUsageLocalDate(value: String): LocalDate? = try {
    LocalDate.parse(value)
} catch (_: DateTimeParseException) {
    null
}

/** Number of whole calendar months between two values, kept for picker stepping. */
fun aidenUsageMonthStep(month: YearMonth, delta: Long): YearMonth = month.plusMonths(delta)

/** True when [month] falls inside a valid range of dates; used by the picker's enabled arrows. */
fun aidenUsageMonthWithin(month: YearMonth, months: List<YearMonth>): Boolean = month in months

/** A safe DateTimeException-free helper for tests and pickers that get an invalid month string. */
fun aidenUsageParseMonth(value: String): YearMonth? = try {
    YearMonth.parse(value)
} catch (_: DateTimeException) {
    null
}
