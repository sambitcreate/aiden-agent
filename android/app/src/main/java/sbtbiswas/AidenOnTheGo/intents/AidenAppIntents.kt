package sbtbiswas.AidenOnTheGo.intents

import android.content.Context
import android.content.SharedPreferences
import androidx.core.content.edit
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import sbtbiswas.AidenOnTheGo.notifications.AidenDeepLink

@Serializable
data class AidenIntentInstallationRecord(
    val id: String,
    val name: String
)

@Serializable
data class AidenIntentWorkspaceRecord(
    val id: String,
    val instanceId: String,
    val name: String,
    val archived: Boolean = false
)

@Serializable
data class AidenIntentChatRecord(
    val id: String,
    val instanceId: String,
    val title: String = "",
    val workspaceId: String? = null,
    val updatedAtEpochMs: Long = 0L
)

@Serializable
data class AidenIntentBotRecord(
    val id: String,
    val instanceId: String,
    val name: String = "",
    val isFavorite: Boolean = false,
    val lastActiveAtEpochMs: Long = 0L
)

@Serializable
data class AidenIntentCatalogSnapshot(
    val installations: List<AidenIntentInstallationRecord> = emptyList(),
    val workspaces: List<AidenIntentWorkspaceRecord> = emptyList(),
    val activeInstallationId: String? = null,
    val recentChats: List<AidenIntentChatRecord> = emptyList(),
    val bots: List<AidenIntentBotRecord> = emptyList(),
    val archivedWorkspaceIdsByInstance: Map<String, List<String>> = emptyMap()
)

/**
 * Projects the shared App Intents catalog into dynamic launcher shortcut descriptors.
 * Purely derived from the catalog; never includes credentials, endpoints, or filesystem paths.
 */
fun AidenIntentCatalogSnapshot.toLauncherShortcutSpecs(
    maxCount: Int = AidenLauncherShortcutPlanner.DEFAULT_MAX_COUNT,
    redactSensitive: Boolean = false
): List<AidenLauncherShortcutSpec> =
    AidenLauncherShortcutPlanner.plan(this, maxCount, redactSensitive)

class AidenIntentCatalogStore(context: Context) {
    private val prefs: SharedPreferences =
        context.getSharedPreferences("aiden_intent_catalog_prefs", Context.MODE_PRIVATE)
    private val json = Json { ignoreUnknownKeys = true }

    fun load(): AidenIntentCatalogSnapshot {
        val raw = prefs.getString(KEY_CATALOG, null) ?: return AidenIntentCatalogSnapshot()
        return try {
            sanitize(json.decodeFromString<AidenIntentCatalogSnapshot>(raw))
        } catch (_: Exception) {
            AidenIntentCatalogSnapshot()
        }
    }

    fun update(
        installations: List<AidenIntentInstallationRecord>,
        activeInstallationId: String?,
        workspaces: List<AidenIntentWorkspaceRecord>,
        forInstanceId: String? = activeInstallationId,
        recentChats: List<AidenIntentChatRecord>? = null,
        bots: List<AidenIntentBotRecord>? = null,
        archivedWorkspaceIdsByInstance: Map<String, List<String>>? = null
    ) {
        val existing = load()
        val sanitizedInstallations = installations
            .filter { isValidId(it.id) && safeName(it.name) }
            .distinctBy { it.id }
        val installationIds = sanitizedInstallations.mapTo(HashSet()) { it.id }
        val retainedWorkspaces = existing.workspaces.filter {
            it.instanceId != forInstanceId && it.instanceId in installationIds
        }
        val sanitizedWorkspaces = workspaces.filter {
            isValidId(it.id) && isValidId(it.instanceId) && safeName(it.name) && it.instanceId in installationIds
        }
        val mergedChats = if (recentChats == null) {
            existing.recentChats.filter { it.instanceId in installationIds }
        } else {
            val retained = existing.recentChats.filter {
                it.instanceId != forInstanceId && it.instanceId in installationIds
            }
            (retained + recentChats)
                .filter { isValidChat(it) && it.instanceId in installationIds }
                .distinctBy { "${it.instanceId}\u001f${it.id}" }
        }
        val mergedBots = if (bots == null) {
            existing.bots.filter { it.instanceId in installationIds }
        } else {
            val retained = existing.bots.filter {
                it.instanceId != forInstanceId && it.instanceId in installationIds
            }
            (retained + bots)
                .filter { isValidBot(it) && it.instanceId in installationIds }
                .distinctBy { "${it.instanceId}\u001f${it.id}" }
        }
        val mergedArchived = existing.archivedWorkspaceIdsByInstance
            .filterKeys { it in installationIds }
            .toMutableMap()
        archivedWorkspaceIdsByInstance?.forEach { (instanceId, ids) ->
            if (instanceId !in installationIds) return@forEach
            val cleaned = ids.filter { isValidId(it) }.distinct()
            if (cleaned.isEmpty()) {
                mergedArchived.remove(instanceId)
            } else {
                mergedArchived[instanceId] = cleaned
            }
        }
        val snapshot = AidenIntentCatalogSnapshot(
            installations = sanitizedInstallations,
            workspaces = (retainedWorkspaces + sanitizedWorkspaces)
                .distinctBy { "${it.instanceId}\u001f${it.id}" },
            activeInstallationId = activeInstallationId?.takeIf { it in installationIds },
            recentChats = mergedChats,
            bots = mergedBots,
            archivedWorkspaceIdsByInstance = mergedArchived
        )
        val serialized = json.encodeToString(snapshot)
        prefs.edit { putString(KEY_CATALOG, serialized) }
    }

    private fun sanitize(decoded: AidenIntentCatalogSnapshot): AidenIntentCatalogSnapshot {
        val installations = decoded.installations
            .filter { isValidId(it.id) && safeName(it.name) }
            .distinctBy { it.id }
        val installationIds = installations.mapTo(HashSet()) { it.id }
        val workspaces = decoded.workspaces
            .filter {
                isValidId(it.id) && isValidId(it.instanceId) && safeName(it.name) && it.instanceId in installationIds
            }
            .distinctBy { "${it.instanceId}\u001f${it.id}" }
        val recentChats = decoded.recentChats
            .filter { isValidChat(it) && it.instanceId in installationIds }
            .distinctBy { "${it.instanceId}\u001f${it.id}" }
        val bots = decoded.bots
            .filter { isValidBot(it) && it.instanceId in installationIds }
            .distinctBy { "${it.instanceId}\u001f${it.id}" }
        val archived = decoded.archivedWorkspaceIdsByInstance
            .filterKeys { it in installationIds }
            .mapValues { (_, ids) -> ids.filter { isValidId(it) }.distinct() }
            .filterValues { it.isNotEmpty() }
        return AidenIntentCatalogSnapshot(
            installations = installations,
            workspaces = workspaces,
            activeInstallationId = decoded.activeInstallationId?.takeIf { it in installationIds },
            recentChats = recentChats,
            bots = bots,
            archivedWorkspaceIdsByInstance = archived
        )
    }

    private fun isValidChat(record: AidenIntentChatRecord): Boolean =
        isValidId(record.id) &&
            isValidId(record.instanceId) &&
            (record.workspaceId == null || isValidId(record.workspaceId))

    private fun isValidBot(record: AidenIntentBotRecord): Boolean =
        isValidId(record.id) && isValidId(record.instanceId)

    private fun isValidId(value: String): Boolean = AidenDeepLink.isSafeId(value)

    private fun safeName(value: String): Boolean =
        value.isNotBlank() && value.length <= 256 && value.none { Character.isISOControl(it) }

    companion object {
        private const val KEY_CATALOG = "aiden.intent_catalog.v1"
    }
}
