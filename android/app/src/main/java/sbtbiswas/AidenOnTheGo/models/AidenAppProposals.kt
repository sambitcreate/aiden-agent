package sbtbiswas.AidenOnTheGo.models

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import kotlinx.coroutines.ensureActive
import kotlinx.serialization.*
import kotlinx.serialization.encoding.*
import kotlinx.serialization.json.*

private val proposalKinds = setOf(
    "mcp.save", "mcp.remove", "mcp.enable",
    "provider.save", "provider.remove", "provider.settings",
    "workspace.add", "workspace.remove", "workspace.worktree_create", "workspace.worktree_remove", "workspace.toggle_mcp",
    "bot.create", "bot.mcp_grant",
    "skill.propose", "agent.propose", "hook.propose",
    "system.spending", "system.shortcut", "system.web_search", "system.update_restart"
)
private val proposalStatuses = setOf("pending", "approved", "declined", "cancelled", "failed")
private val proposalTokenPattern = Regex("^[A-Za-z0-9_-]{1,128}$")
private val proposalScopePattern = Regex("^[A-Za-z0-9_-]{1,64}$")
private val proposalSecretKeyPattern = Regex("^[A-Za-z0-9._:-]{1,64}$")
private val forbiddenProposalSecretKeys = setOf("__proto__", "constructor", "prototype")
private val proposalDigestPattern = Regex("^[a-f0-9]{64}$")

@Immutable
@Serializable
data class AidenAppProposalRef(
    val version: Int,
    val id: String,
    val kind: String,
    val title: String,
    val summary: String,
    val fallback: String
) {
    val isWireSafe: Boolean
        get() = version == 1 &&
            proposalTokenPattern.matches(id) &&
            kind in proposalKinds &&
            title.isNotEmpty() && title.length <= 200 &&
            summary.length <= 600 &&
            fallback.length <= 600
}

/** Malformed additive proposals must never prevent decoding an ordinary message. */
object AidenAppProposalsSerializer : KSerializer<List<AidenAppProposalRef>?> {
    override val descriptor = JsonElement.serializer().descriptor
    override fun deserialize(decoder: Decoder): List<AidenAppProposalRef>? {
        val input = decoder as JsonDecoder
        val element = input.decodeJsonElement()
        return runCatching { input.json.decodeFromJsonElement<List<AidenAppProposalRef>>(element) }
            .getOrNull()
            ?.takeIf {
                it.isNotEmpty() &&
                    it.size <= 8 &&
                    it.all { ref -> ref.isWireSafe } &&
                    it.map { ref -> ref.id }.distinct().size == it.size
            }
    }

    override fun serialize(encoder: Encoder, value: List<AidenAppProposalRef>?) {
        val output = encoder as JsonEncoder
        output.encodeJsonElement(value?.let { output.json.encodeToJsonElement(it) } ?: JsonNull)
    }
}

@Immutable
@Serializable
data class AidenAppProposalDetailRow(
    val label: String,
    val value: String,
    val monospace: Boolean? = null,
    val multiline: Boolean? = null
) {
    val isWireSafe: Boolean
        get() = label.isNotEmpty() && label.length <= 120 && value.length <= 36_000
}

@Immutable
@Serializable
data class AidenAppProposalScopeOption(
    val id: String,
    val label: String,
    val description: String? = null,
    val digest: String
) {
    val isWireSafe: Boolean
        get() = proposalScopePattern.matches(id) &&
            label.isNotEmpty() && label.length <= 160 &&
            (description?.length ?: 0) <= 500 &&
            proposalDigestPattern.matches(digest)
}

@Immutable
@Serializable
data class AidenAppProposalSecretField(
    val key: String,
    val label: String,
    val description: String? = null,
    val required: Boolean? = null,
    val placeholder: String? = null
) {
    val isWireSafe: Boolean
        get() = key !in forbiddenProposalSecretKeys &&
            proposalSecretKeyPattern.matches(key) &&
            label.isNotEmpty() && label.length <= 160 &&
            (description?.length ?: 0) <= 500 &&
            (placeholder?.length ?: 0) <= 160
}

@Immutable
@Serializable
data class AidenAppProposalView(
    val version: Int,
    val id: String,
    val chatId: String,
    val workspaceId: String? = null,
    val kind: String,
    val status: String,
    val title: String,
    val summary: String,
    val details: List<AidenAppProposalDetailRow>,
    val warnings: List<String>? = null,
    val digest: String,
    val scopeOptions: List<AidenAppProposalScopeOption>? = null,
    val defaultScopeId: String? = null,
    val secretFields: List<AidenAppProposalSecretField>? = null,
    val oauthServerId: String? = null,
    val approveLabel: String? = null,
    val createdAt: Long,
    val settledAt: Long? = null,
    val outcomeMessage: String? = null,
    val remoteSupported: Boolean? = null
) {
    val isWireSafe: Boolean
        get() {
            val scopes = scopeOptions.orEmpty()
            val secrets = secretFields.orEmpty()
            return version == 1 &&
                proposalTokenPattern.matches(id) &&
                chatId.isNotEmpty() && chatId.length <= 128 &&
                (workspaceId == null || workspaceId.length <= 128) &&
                kind in proposalKinds &&
                status in proposalStatuses &&
                title.isNotEmpty() && title.length <= 200 &&
                summary.length <= 600 &&
                details.size <= 32 && details.all { it.isWireSafe } &&
                (warnings?.size ?: 0) <= 16 && (warnings?.all { it.length <= 500 } ?: true) &&
                proposalDigestPattern.matches(digest) &&
                scopes.size <= 8 && scopes.map { it.id }.distinct().size == scopes.size && scopes.all { it.isWireSafe } &&
                (defaultScopeId == null || proposalScopePattern.matches(defaultScopeId)) &&
                secrets.size <= 8 && secrets.map { it.key }.distinct().size == secrets.size && secrets.all { it.isWireSafe } &&
                (oauthServerId == null || oauthServerId.length <= 128) &&
                (approveLabel == null || approveLabel.length <= 80) &&
                createdAt >= 0L && (settledAt == null || settledAt >= 0L) &&
                (outcomeMessage == null || outcomeMessage.length <= 1_000)
        }
}

@Immutable
@Serializable
data class AidenAppProposalDecision(
    val decision: String,
    val digest: String,
    val scopeId: String? = null,
    val secrets: Map<String, String>? = null
) {
    val isWireSafe: Boolean
        get() {
            val totalSecretChars = secrets?.values?.sumOf { it.length } ?: 0
            return (decision == "approve" || decision == "decline") &&
                proposalDigestPattern.matches(digest) &&
                (scopeId == null || proposalScopePattern.matches(scopeId)) &&
                (secrets?.size ?: 0) <= 8 &&
                totalSecretChars <= 24_576 &&
                (secrets?.all { (k, v) -> k !in forbiddenProposalSecretKeys && proposalSecretKeyPattern.matches(k) && v.length <= 16_384 } ?: true)
        }
}

@Stable
class AidenAppProposalCache {
    private val state = kotlinx.coroutines.flow.MutableStateFlow<Map<String, AidenAppProposalView>>(emptyMap())
    val views: kotlinx.coroutines.flow.StateFlow<Map<String, AidenAppProposalView>> = state
    private val tracked = linkedMapOf<String, AidenAppProposalRef>()
    private var generation = 0L
    private var readSerial = 0L
    private val reads = mutableMapOf<String, Long>()

    private fun beginRead(ref: AidenAppProposalRef): Long {
        readSerial++
        reads[ref.id] = readSerial
        return readSerial
    }

    private fun isCurrent(ref: AidenAppProposalRef, epoch: Long, token: Long) =
        epoch == generation && tracked[ref.id] == ref && reads[ref.id] == token

    suspend fun load(
        ref: AidenAppProposalRef,
        read: suspend (AidenAppProposalRef) -> AidenAppProposalView
    ): AidenAppProposalView {
        check(tracked.containsKey(ref.id) || tracked.size < 24)
        tracked[ref.id] = ref
        val epoch = generation
        val token = beginRead(ref)
        try {
            val value = read(ref)
            kotlinx.coroutines.currentCoroutineContext().ensureActive()
            if (!isCurrent(ref, epoch, token)) throw kotlinx.coroutines.CancellationException("Card replaced")
            if (state.value[ref.id] != value) state.value = state.value + (ref.id to value)
            return value
        } catch (error: Exception) {
            if (isCurrent(ref, epoch, token)) state.value = state.value - ref.id
            throw error
        }
    }

    fun update(view: AidenAppProposalView) {
        if (tracked.containsKey(view.id) && state.value[view.id] != view) {
            state.value = state.value + (view.id to view)
        }
    }

    fun remove(ref: AidenAppProposalRef) {
        tracked.remove(ref.id)
        reads.remove(ref.id)
        if (state.value.containsKey(ref.id)) state.value = state.value - ref.id
    }

    fun clearViews() {
        generation++
        if (state.value.isNotEmpty()) state.value = emptyMap()
    }

    suspend fun refresh(read: suspend (AidenAppProposalRef) -> AidenAppProposalView) {
        // Settled proposals are immutable on the host; only refresh missing or pending cards.
        val pendingRefs = tracked.values.filter { ref ->
            val existing = state.value[ref.id]
            existing == null || existing.status == "pending"
        }
        if (pendingRefs.isEmpty()) return
        val epoch = ++generation
        for (ref in pendingRefs) {
            if (epoch != generation) return
            if (tracked[ref.id] != ref) continue
            val token = beginRead(ref)
            try {
                val value = read(ref)
                kotlinx.coroutines.currentCoroutineContext().ensureActive()
                if (epoch != generation) return
                if (isCurrent(ref, epoch, token) && state.value[ref.id] != value) {
                    state.value = state.value + (ref.id to value)
                }
            } catch (error: Exception) {
                if (error is kotlinx.coroutines.CancellationException) throw error
                if (epoch != generation) return
                if (isCurrent(ref, epoch, token)) state.value = state.value - ref.id
            }
        }
    }
}
