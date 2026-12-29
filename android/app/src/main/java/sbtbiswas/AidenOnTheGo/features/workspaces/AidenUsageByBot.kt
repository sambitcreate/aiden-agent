package sbtbiswas.AidenOnTheGo.features.workspaces

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSemanticAvatarView
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarRecipe
import sbtbiswas.AidenOnTheGo.models.AidenBotSpendingList
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotCache
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import java.text.NumberFormat
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

/** One Bot's spend this spending month on one computer, named from that computer's Bot list. */
data class AidenUsageBotSpend(
    val botId: String,
    val name: String,
    val avatar: AidenBotSemanticAvatar,
    val spentUsd: Double,
    val limitUsd: Double?,
    /** When the computer's spending month began: the first of the month unless moved. */
    val periodStart: Instant
) {
    companion object {
        /**
         * Joins `GET /spending/bots` with the computer's Bot list. A row whose Bot isn't on the
         * list has no name to show and is left out; the rest keep the computer's order.
         */
        fun named(spending: AidenBotSpendingList, bots: List<AidenBotSummary>): List<AidenUsageBotSpend> {
            val byId = bots.associateBy { it.id }
            return spending.bots.mapNotNull { row ->
                val bot = byId[row.botId] ?: return@mapNotNull null
                AidenUsageBotSpend(
                    botId = row.botId,
                    name = bot.name,
                    avatar = bot.avatar.semantic,
                    spentUsd = row.spentUsd,
                    limitUsd = row.limitUsd,
                    periodStart = row.periodStart
                )
            }
        }
    }
}

/** One computer's By-Bot rows as reported, before they are merged for the section. */
data class AidenUsageBotMachineSpend(
    val instanceId: String,
    val name: String,
    val rows: List<AidenUsageBotSpend>,
    val isSaved: Boolean
)

/** A By Bot row on the Usage page. */
data class AidenUsageBotRow(
    val id: String,
    val name: String,
    val avatar: AidenBotSemanticAvatar,
    val spentUsd: Double,
    val limitUsd: Double?,
    val periodStart: Instant,
    /** The computer the Bot is on, given when Bots from more than one show. */
    val machine: String?,
    /** Its computer can't answer this time, so this is the last spend it gave. */
    val isSaved: Boolean,
    /** Optional per-Bot token usage when a host supplies it. */
    val tokens: Int? = null,
    /** Optional per-Bot run count when a host supplies it. */
    val runs: Int? = null
) {
    fun amount(locale: Locale = Locale.getDefault()): String = aidenUsageFormattedCost(spentUsd, locale)

    /** The line under the name: the computer, the limit, and whether the amount is a saved one. */
    fun detail(
        locale: Locale = Locale.getDefault(),
        limitFormat: String = "%1\$s limit",
        lastSaved: String = "Last saved"
    ): String? {
        val parts = mutableListOf<String>()
        machine?.let { parts += it }
        limitUsd?.let { parts += String.format(locale, limitFormat, aidenUsageFormattedCost(it, locale)) }
        if (isSaved) parts += lastSaved
        return if (parts.isEmpty()) null else parts.joinToString(" · ")
    }

    fun shareOf(total: Double): Float = aidenUsageBotShare(spentUsd, total)
}

/** Share of total spend as a bar fraction in 0..1. */
fun aidenUsageBotShare(spentUsd: Double, totalUsd: Double): Float {
    if (!spentUsd.isFinite() || !totalUsd.isFinite() || totalUsd <= 0.0 || spentUsd <= 0.0) return 0f
    return (spentUsd / totalUsd).coerceIn(0.0, 1.0).toFloat()
}

/** What the By Bot section shows. */
sealed class AidenUsageBotSection {
    /** No computer in scope gives spend by Bot, or no Bot spent anything. */
    data object Hidden : AidenUsageBotSection()

    /** A computer that gives it is still answering and none has yet. */
    data object Loading : AidenUsageBotSection()

    data class Rows(val rows: List<AidenUsageBotRow>) : AidenUsageBotSection()

    companion object {
        /**
         * Each computer's spend, most spent first across them all. Computers are named on the
         * rows only when more than one has Bots that spent.
         */
        fun make(spend: List<AidenUsageBotMachineSpend>, isLoading: Boolean): AidenUsageBotSection {
            val spending = spend.filter { it.rows.isNotEmpty() }
            if (spending.isEmpty()) return if (isLoading) Loading else Hidden
            val namesMachines = spending.size > 1
            val rows = spending.flatMap { host ->
                host.rows.map { row ->
                    AidenUsageBotRow(
                        id = "${host.instanceId}/${row.botId}",
                        name = row.name,
                        avatar = row.avatar,
                        spentUsd = row.spentUsd,
                        limitUsd = row.limitUsd,
                        periodStart = row.periodStart,
                        machine = if (namesMachines) host.name else null,
                        isSaved = host.isSaved
                    )
                }
            }
            return Rows(rows.sortedWith(compareByDescending<AidenUsageBotRow> { it.spentUsd }.thenBy { it.name }))
        }

        /**
         * The section's footer, naming the span the amounts cover. A spending month that starts on
         * the first is this month; one the person moved says the day it began.
         */
        fun footer(
            rows: List<AidenUsageBotRow>,
            zone: ZoneId = ZoneId.systemDefault(),
            locale: Locale = Locale.getDefault(),
            thisMonth: String = "Each Bot’s spend this month.",
            sinceBegan: String = "Each Bot’s spend since its computer’s spending month began.",
            sinceFormat: String = "Each Bot’s spend since %1\$s."
        ): String {
            val starts = rows.map { it.periodStart.atZone(zone).toLocalDate() }.toSet()
            if (starts.isNotEmpty() && starts.all { it.dayOfMonth == 1 }) return thisMonth
            if (starts.size != 1) return sinceBegan
            val start = starts.first()
            val formatted = start.format(DateTimeFormatter.ofPattern("MMM d", locale))
            return String.format(locale, sinceFormat, formatted)
        }
    }
}

/**
 * Whether this computer is expected to give spend by Bot; nil while `GET /server` hasn't
 * answered yet, so there is no telling. Only the Aiden desktop app serves the ledger and only
 * a phone holding `bot:read` may ask.
 */
fun aidenUsageBotSpendingOffered(installation: AidenInstallation?, server: AidenServer?): Boolean? {
    if (installation == null || !installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_READ)) return false
    if (server == null) return null
    return server.host?.kind == sbtbiswas.AidenOnTheGo.models.AidenServerHost.Kind.DESKTOP
}

@Serializable
private data class AidenUsageBotSpendSnapshot(
    val botId: String,
    val name: String,
    val avatar: AidenBotAvatarRecipe,
    val spentUsd: Double,
    val limitUsd: Double?,
    val periodStartEpochMs: Long
)

private fun AidenUsageBotSpend.toSnapshot(): AidenUsageBotSpendSnapshot {
    val recipe = when (val semantic = avatar) {
        is AidenBotSemanticAvatar.Recipe -> semantic.recipe
    }
    return AidenUsageBotSpendSnapshot(
        botId = botId,
        name = name,
        avatar = recipe,
        spentUsd = spentUsd,
        limitUsd = limitUsd,
        periodStartEpochMs = periodStart.toEpochMilli()
    )
}

private fun AidenUsageBotSpendSnapshot.toSpend(): AidenUsageBotSpend = AidenUsageBotSpend(
    botId = botId,
    name = name,
    avatar = AidenBotSemanticAvatar.Recipe(avatar),
    spentUsd = spentUsd,
    limitUsd = limitUsd,
    periodStart = Instant.ofEpochMilli(periodStartEpochMs)
)

/** Saved spend by Bot, scoped to the pairing's device as well as its computer. */
internal object AidenUsageBotSpendCache {
    private val serializer = ListSerializer(AidenUsageBotSpendSnapshot.serializer())

    private fun key(deviceId: String): String = "usage-by-bot\u0000$deviceId"

    fun load(cache: AidenReadSnapshotCache, instanceId: String, deviceId: String): List<AidenUsageBotSpend>? =
        cache.load(instanceId, key(deviceId), serializer)?.map { it.toSpend() }

    fun storeIfCurrent(
        coordinator: AidenRemoteCoordinator,
        client: AidenRemoteClient?,
        instanceId: String,
        deviceId: String,
        spend: List<AidenUsageBotSpend>
    ): Boolean = coordinator.storeReadSnapshotIfCurrent(
        client = client,
        instanceId = instanceId,
        key = key(deviceId),
        value = spend.map { it.toSnapshot() },
        serializer = serializer
    )
}

/** The By Bot section on the Usage page. */
@Composable
fun AidenUsageByBotSection(
    section: AidenUsageBotSection,
    modifier: Modifier = Modifier
) {
    when (section) {
        AidenUsageBotSection.Hidden -> Unit
        AidenUsageBotSection.Loading -> {
            val palette = AidenTheme.palette
            val loadingDescription = stringResource(R.string.usage_by_bot_loading_cd)
            Column(
                modifier = modifier
                    .fillMaxWidth()
                    .clearAndSetSemantics { contentDescription = loadingDescription },
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                Text(
                    text = stringResource(R.string.usage_by_bot_title),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.secondary,
                    modifier = Modifier.padding(start = 4.dp)
                )
                Surface(color = palette.raised, shape = MaterialTheme.shapes.large, modifier = Modifier.fillMaxWidth()) {
                    Column(Modifier.padding(horizontal = 16.dp)) {
                        repeat(2) { index ->
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                modifier = Modifier.fillMaxWidth().padding(vertical = 12.dp)
                            ) {
                                AidenSkeletonBlock(width = 28.dp, height = 28.dp, shape = CircleShape)
                                Spacer(Modifier.width(12.dp))
                                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                    AidenSkeletonBlock(width = if (index == 0) 120.dp else 96.dp, height = 12.dp)
                                }
                                AidenSkeletonBlock(width = 52.dp, height = 12.dp)
                            }
                            if (index == 0) HorizontalDivider(color = palette.secondary.copy(alpha = .18f))
                        }
                    }
                }
                Text(
                    text = stringResource(R.string.usage_by_bot_footer_month),
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    modifier = Modifier.padding(horizontal = 4.dp)
                )
            }
        }
        is AidenUsageBotSection.Rows -> {
            val palette = AidenTheme.palette
            val rows = section.rows
            val total = rows.sumOf { it.spentUsd }
            Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    text = stringResource(R.string.usage_by_bot_title),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.secondary,
                    modifier = Modifier.padding(start = 4.dp)
                )
                Surface(color = palette.raised, shape = MaterialTheme.shapes.large, modifier = Modifier.fillMaxWidth()) {
                    Column(Modifier.padding(horizontal = 16.dp)) {
                        rows.forEachIndexed { index, row ->
                            AidenUsageBotRowView(row, total)
                            if (index < rows.lastIndex) HorizontalDivider(color = palette.secondary.copy(alpha = .18f))
                        }
                    }
                }
                Text(
                    text = AidenUsageBotSection.footer(
                        rows = rows,
                        thisMonth = stringResource(R.string.usage_by_bot_footer_month),
                        sinceBegan = stringResource(R.string.usage_by_bot_footer_began),
                        sinceFormat = stringResource(R.string.usage_by_bot_footer_since)
                    ),
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    modifier = Modifier.padding(horizontal = 4.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenUsageBotRowView(row: AidenUsageBotRow, totalSpent: Double) {
    val palette = AidenTheme.palette
    val locale = Locale.getDefault()
    val integer = remember(locale) { NumberFormat.getIntegerInstance(locale) }
    val detail = row.detail(
        locale = locale,
        limitFormat = stringResource(R.string.usage_by_bot_limit),
        lastSaved = stringResource(R.string.usage_by_bot_last_saved)
    )
    val amount = row.amount(locale)
    val share = row.shareOf(totalSpent)
    val sharePercent = NumberFormat.getPercentInstance(locale).format(share.toDouble())
    val shareDescription = stringResource(R.string.usage_by_bot_share, sharePercent)
    val tokensPart = row.tokens?.let { count ->
        pluralStringResource(R.plurals.usage_by_bot_tokens, count, integer.format(count))
    }
    val runsPart = row.runs?.let { count ->
        if (count == 1) stringResource(R.string.usage_run_one)
        else stringResource(R.string.usage_model_runs, integer.format(count))
    }
    val usageParts = listOfNotNull(tokensPart, runsPart)
    val description = listOfNotNull(
        row.name,
        amount,
        detail,
        shareDescription,
        usageParts.takeIf { it.isNotEmpty() }?.joinToString(" · ")
    ).joinToString(", ")
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .padding(vertical = 12.dp)
            .testTag("usage-bot-${row.id}")
            .clearAndSetSemantics { contentDescription = description }
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
            AidenBotSemanticAvatarView(avatar = row.avatar, name = row.name, size = 28.dp)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(
                    text = row.name,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                if (detail != null) {
                    Text(
                        text = detail,
                        style = MaterialTheme.typography.labelSmall,
                        color = palette.secondary,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
            Spacer(Modifier.width(8.dp))
            Text(
                text = amount,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground
            )
        }
        Spacer(Modifier.height(8.dp))
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(4.dp)
                .clip(CircleShape)
                .background(palette.sidebar)
        ) {
            Box(
                modifier = Modifier
                    .fillMaxWidth(share.coerceIn(0f, 1f))
                    .height(4.dp)
                    .clip(CircleShape)
                    .background(palette.accent)
            )
        }
        Spacer(Modifier.height(4.dp))
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
            Text(
                text = "$sharePercent",
                style = MaterialTheme.typography.labelSmall,
                color = palette.secondary
            )
            if (usageParts.isNotEmpty()) {
                Text(
                    text = " · " + usageParts.joinToString(" · "),
                    style = MaterialTheme.typography.labelSmall,
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
    }
}
