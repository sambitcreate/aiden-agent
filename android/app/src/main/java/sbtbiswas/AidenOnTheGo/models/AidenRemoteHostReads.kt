package sbtbiswas.AidenOnTheGo.models

import kotlinx.serialization.Serializable
import sbtbiswas.AidenOnTheGo.protocol.AidenBotContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import sbtbiswas.AidenOnTheGo.protocol.InstantIso8601Serializer
import java.time.Instant

// Contract revision 71: the host-level reads a phone can show. Keep-awake on the computer, each
// Bot's spend this period, and the pages a workspace keeps.

/** `GET|PATCH /server/keep-awake`. Where it is unsupported, it is off and [active] is absent. */
@Serializable
data class AidenKeepAwakeStatus(
    /** Opaque; sent back as `If-Match` to change the setting. */
    val revision: String,
    /** Whether this computer can keep itself awake at all. */
    val supported: Boolean,
    /** The person's setting. */
    val enabled: Boolean,
    /** Whether it is holding the computer awake now, when the host can tell. */
    val active: Boolean? = null
) {
    init {
        AidenBotWire.validateString(revision, "keepAwake.revision", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        if (!supported && (enabled || active != null)) {
            throw AidenBotContractException.InvalidCombination("keepAwake")
        }
    }
}

/** `PATCH /server/keep-awake`: exactly the switch and the foreground confirmation. */
@Serializable
data class AidenKeepAwakeMutation(
    val enabled: Boolean,
    val confirmedForeground: Boolean = true
)

/** One Bot's spend this spending period, in US dollars. */
@Serializable
data class AidenBotSpendRow(
    val botId: String,
    val spentUsd: Double,
    @Serializable(with = InstantIso8601Serializer::class) val periodStart: Instant,
    @Serializable(with = InstantIso8601Serializer::class) val periodEnd: Instant,
    /** The Bot's monthly limit, or null when none applies. The key is always sent. */
    val limitUsd: Double?
) {
    init {
        AidenBotWire.validateIdentifier(botId, "spending.botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        if (!spentUsd.isFinite() || spentUsd <= 0 || spentUsd > MAX_AMOUNT ||
            (limitUsd != null && (!limitUsd.isFinite() || limitUsd < 0 || limitUsd > MAX_AMOUNT)) ||
            !periodEnd.isAfter(periodStart)
        ) {
            throw AidenBotContractException.InvalidField("spending.row")
        }
    }

    companion object {
        const val MAX_AMOUNT = 1_000_000_000.0
    }
}

/** `GET /spending/bots?period=current`. Bots with no spend this period are left out. */
@Serializable
data class AidenBotSpendingList(
    /** The current period's start; absent only on an empty list. */
    @Serializable(with = InstantIso8601Serializer::class) val periodStart: Instant? = null,
    val bots: List<AidenBotSpendRow>
) {
    init {
        if (bots.size > MAX_ROWS || bots.map { it.botId }.toSet().size != bots.size) {
            throw AidenBotContractException.InvalidField("spending.bots")
        }
    }

    /** One Bot's row, or null when it spent nothing this period. */
    fun rowForBot(botId: String): AidenBotSpendRow? = bots.firstOrNull { it.botId == botId }

    companion object {
        const val MAX_ROWS = 500
    }
}

/** One saved page in a workspace, by name. Never a path. Kinds this phone doesn't know are kept. */
@Serializable
data class AidenWorkspaceArtifactSummary(
    val id: String,
    val title: String,
    val kind: String,
    @Serializable(with = InstantIso8601Serializer::class) val updatedAt: Instant
) {
    init {
        if (!isArtifactId(id)) throw AidenBotContractException.InvalidField("artifact.id")
        AidenBotWire.validateString(title, "artifact.title", MAX_TITLE_LENGTH)
        AidenBotWire.validateString(kind, "artifact.kind", 64)
    }

    companion object {
        const val PAGE = "page"
        const val MAX_TITLE_LENGTH = 120
        private val ID = Regex("^[A-Za-z0-9_-]{1,64}$")

        /** The only ids that go into the document route. */
        fun isArtifactId(value: String): Boolean = ID.matches(value)
    }
}

/** `GET /workspaces/{id}/artifacts`, newest first. */
@Serializable
data class AidenWorkspaceArtifactList(
    val artifacts: List<AidenWorkspaceArtifactSummary>,
    /** The workspace holds more pages than the list carries. */
    val truncated: Boolean = false
) {
    init {
        if (artifacts.size > MAX_ARTIFACTS || artifacts.map { it.id }.toSet().size != artifacts.size) {
            throw AidenBotContractException.InvalidField("artifacts")
        }
    }

    companion object {
        const val MAX_ARTIFACTS = 100
    }
}
