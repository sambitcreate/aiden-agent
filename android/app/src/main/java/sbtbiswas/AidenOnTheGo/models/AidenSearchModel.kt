package sbtbiswas.AidenOnTheGo.models

import androidx.compose.runtime.Immutable
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import java.io.File
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.time.Instant
import java.util.Locale

/** What a cross-machine search result is, in display and grouping order. */
enum class AidenSearchCategory {
    CHAT,
    BOT,
    WORKSPACE,
    MACHINE
}

/**
 * The search page's scope bar. [ALL] searches every category; the other
 * scopes limit results to one kind of thing.
 */
enum class AidenSearchScope {
    ALL,
    CHATS,
    BOTS,
    WORKSPACES,
    MACHINES;

    fun includes(category: AidenSearchCategory): Boolean = when (this) {
        ALL -> true
        CHATS -> category == AidenSearchCategory.CHAT
        BOTS -> category == AidenSearchCategory.BOT
        WORKSPACES -> category == AidenSearchCategory.WORKSPACE
        MACHINES -> category == AidenSearchCategory.MACHINE
    }
}

/**
 * How a result matched, from strongest to weakest. The engine sorts on [rank]
 * first and recency second, so an exact title always leads a prefix, and a
 * prefix leads a match found only in supporting metadata.
 */
enum class AidenSearchRelevance(val rank: Int) {
    EXACT(0),
    PREFIX(1),
    WORD_PREFIX(2),
    SUBSTRING(3),
    METADATA(4)
}

@Immutable
data class AidenSearchChatEntry(
    val id: String,
    val title: String,
    val instanceId: String,
    val machineName: String,
    val workspaceName: String? = null,
    val subtitle: String? = null,
    val updatedAt: Instant? = null,
    val isOnline: Boolean = true
)

@Immutable
data class AidenSearchBotEntry(
    val id: String,
    val name: String,
    val instanceId: String,
    val machineName: String,
    val purpose: String = "",
    val subtitle: String? = null,
    val updatedAt: Instant? = null,
    val isOnline: Boolean = true
)

@Immutable
data class AidenSearchWorkspaceEntry(
    val id: String,
    val name: String,
    val instanceId: String,
    val machineName: String,
    val branchName: String? = null,
    val repositoryName: String? = null,
    val subtitle: String? = null,
    val updatedAt: Instant? = null,
    val isOnline: Boolean = true
)

@Immutable
data class AidenSearchMachineEntry(
    val instanceId: String,
    val name: String,
    val subtitle: String? = null,
    val isOnline: Boolean = true,
    val lastConnectedAt: Instant? = null
)

/** Everything the local search index needs, gathered across every paired computer. */
@Immutable
data class AidenSearchIndexInput(
    val chats: List<AidenSearchChatEntry> = emptyList(),
    val bots: List<AidenSearchBotEntry> = emptyList(),
    val workspaces: List<AidenSearchWorkspaceEntry> = emptyList(),
    val machines: List<AidenSearchMachineEntry> = emptyList()
) {
    /** The distinct paired computers represented in this index. */
    val machineIds: Set<String>
        get() = buildSet {
            machines.forEach { add(it.instanceId) }
            chats.forEach { add(it.instanceId) }
            bots.forEach { add(it.instanceId) }
            workspaces.forEach { add(it.instanceId) }
        }

    /** Whether rows need a machine attribution badge, because more than one computer is indexed. */
    val hasMultipleMachines: Boolean get() = machineIds.size > 1
}

/** A ranked search hit, carrying the host-scoped destination and its matching title range. */
@Immutable
sealed class AidenSearchResult {
    abstract val key: String
    abstract val instanceId: String
    abstract val machineName: String
    abstract val title: String
    abstract val subtitle: String?
    abstract val updatedAt: Instant?
    abstract val relevanceRank: AidenSearchRelevance
    abstract val highlightRange: IntRange?
    abstract val isOnline: Boolean
    abstract val category: AidenSearchCategory

    val highlightStart: Int? get() = highlightRange?.first
    val highlightEndExclusive: Int? get() = highlightRange?.let { it.last + 1 }

    @Immutable
    data class ChatResult(
        val chatId: String,
        override val instanceId: String,
        override val machineName: String,
        override val title: String,
        override val subtitle: String?,
        val workspaceName: String?,
        override val updatedAt: Instant?,
        override val relevanceRank: AidenSearchRelevance,
        override val highlightRange: IntRange?,
        override val isOnline: Boolean
    ) : AidenSearchResult() {
        override val key: String get() = "$instanceId:chat:$chatId"
        override val category: AidenSearchCategory get() = AidenSearchCategory.CHAT
    }

    @Immutable
    data class BotResult(
        val botId: String,
        override val instanceId: String,
        override val machineName: String,
        override val title: String,
        override val subtitle: String?,
        val purpose: String,
        override val updatedAt: Instant?,
        override val relevanceRank: AidenSearchRelevance,
        override val highlightRange: IntRange?,
        override val isOnline: Boolean
    ) : AidenSearchResult() {
        override val key: String get() = "$instanceId:bot:$botId"
        override val category: AidenSearchCategory get() = AidenSearchCategory.BOT
    }

    @Immutable
    data class WorkspaceResult(
        val workspaceId: String,
        override val instanceId: String,
        override val machineName: String,
        override val title: String,
        override val subtitle: String?,
        val branchName: String?,
        val repositoryName: String?,
        override val updatedAt: Instant?,
        override val relevanceRank: AidenSearchRelevance,
        override val highlightRange: IntRange?,
        override val isOnline: Boolean
    ) : AidenSearchResult() {
        override val key: String get() = "$instanceId:workspace:$workspaceId"
        override val category: AidenSearchCategory get() = AidenSearchCategory.WORKSPACE
    }

    @Immutable
    data class MachineResult(
        override val instanceId: String,
        override val machineName: String,
        override val title: String,
        override val subtitle: String?,
        override val updatedAt: Instant?,
        override val relevanceRank: AidenSearchRelevance,
        override val highlightRange: IntRange?,
        override val isOnline: Boolean
    ) : AidenSearchResult() {
        override val key: String get() = "machine:$instanceId"
        override val category: AidenSearchCategory get() = AidenSearchCategory.MACHINE
    }
}

/**
 * Local, case-insensitive search across every paired computer's indexed chats,
 * Bots, workspaces, and computers. Query tokens are matched as word prefixes or
 * substrings; exact and prefix title matches rank before metadata-only matches,
 * and recency breaks ties at the same rank.
 */
object AidenSearchEngine {
    private val WHITESPACE = Regex("\\s+")

    fun search(
        query: String,
        scope: AidenSearchScope,
        index: AidenSearchIndexInput
    ): List<AidenSearchResult> {
        val trimmed = query.trim()
        if (trimmed.isEmpty()) return emptyList()
        val tokens = trimmed.split(WHITESPACE).filter { it.isNotEmpty() }.map { it.lowercase(Locale.ROOT) }
        if (tokens.isEmpty()) return emptyList()
        val normalizedQuery = tokens.joinToString(" ")
        val machinesById = index.machines.associate { it.instanceId to it.name }
        val results = ArrayList<AidenSearchResult>()

        if (scope.includes(AidenSearchCategory.CHAT)) {
            index.chats.forEach { entry ->
                val metadata = listOfNotNull(entry.workspaceName, entry.machineName, entry.subtitle)
                val match = match(entry.title, metadata, normalizedQuery, tokens) ?: return@forEach
                val subtitle = listOfNotNull(
                    entry.workspaceName?.takeIf { it.isNotBlank() },
                    entry.subtitle?.takeIf { it.isNotBlank() }
                ).distinct().joinToString(" · ").ifEmpty { null }
                results += AidenSearchResult.ChatResult(
                    chatId = entry.id,
                    instanceId = entry.instanceId,
                    machineName = entry.machineName.ifBlank { machinesById[entry.instanceId].orEmpty() },
                    title = entry.title,
                    subtitle = subtitle,
                    workspaceName = entry.workspaceName,
                    updatedAt = entry.updatedAt,
                    relevanceRank = match.relevance,
                    highlightRange = match.highlightRange,
                    isOnline = entry.isOnline
                )
            }
        }

        if (scope.includes(AidenSearchCategory.BOT)) {
            index.bots.forEach { entry ->
                val metadata = listOfNotNull(entry.purpose, entry.machineName, entry.subtitle)
                val match = match(entry.name, metadata, normalizedQuery, tokens) ?: return@forEach
                val subtitle = entry.purpose.takeIf { it.isNotBlank() }
                    ?: entry.subtitle?.takeIf { it.isNotBlank() }
                results += AidenSearchResult.BotResult(
                    botId = entry.id,
                    instanceId = entry.instanceId,
                    machineName = entry.machineName.ifBlank { machinesById[entry.instanceId].orEmpty() },
                    title = entry.name,
                    subtitle = subtitle,
                    purpose = entry.purpose,
                    updatedAt = entry.updatedAt,
                    relevanceRank = match.relevance,
                    highlightRange = match.highlightRange,
                    isOnline = entry.isOnline
                )
            }
        }

        if (scope.includes(AidenSearchCategory.WORKSPACE)) {
            index.workspaces.forEach { entry ->
                val metadata = listOfNotNull(entry.branchName, entry.repositoryName, entry.machineName, entry.subtitle)
                val match = match(entry.name, metadata, normalizedQuery, tokens) ?: return@forEach
                val subtitle = listOfNotNull(
                    entry.branchName?.takeIf { it.isNotBlank() },
                    entry.repositoryName?.takeIf { it.isNotBlank() },
                    entry.subtitle?.takeIf { it.isNotBlank() }
                ).distinct().joinToString(" · ").ifEmpty { null }
                results += AidenSearchResult.WorkspaceResult(
                    workspaceId = entry.id,
                    instanceId = entry.instanceId,
                    machineName = entry.machineName.ifBlank { machinesById[entry.instanceId].orEmpty() },
                    title = entry.name,
                    subtitle = subtitle,
                    branchName = entry.branchName,
                    repositoryName = entry.repositoryName,
                    updatedAt = entry.updatedAt,
                    relevanceRank = match.relevance,
                    highlightRange = match.highlightRange,
                    isOnline = entry.isOnline
                )
            }
        }

        if (scope.includes(AidenSearchCategory.MACHINE)) {
            index.machines.forEach { entry ->
                val metadata = listOfNotNull(entry.subtitle)
                val match = match(entry.name, metadata, normalizedQuery, tokens) ?: return@forEach
                results += AidenSearchResult.MachineResult(
                    instanceId = entry.instanceId,
                    machineName = entry.name,
                    title = entry.name,
                    subtitle = entry.subtitle?.takeIf { it.isNotBlank() },
                    updatedAt = entry.lastConnectedAt,
                    relevanceRank = match.relevance,
                    highlightRange = match.highlightRange,
                    isOnline = entry.isOnline
                )
            }
        }

        return results.sortedWith(
            compareBy<AidenSearchResult> { it.relevanceRank.rank }
                .thenByDescending { it.updatedAt?.toEpochMilli() ?: Long.MIN_VALUE }
                .thenBy { it.category.ordinal }
                .thenBy { it.title.lowercase(Locale.ROOT) }
                .thenBy { it.key }
        )
    }

    private data class SearchMatch(val relevance: AidenSearchRelevance, val highlightRange: IntRange?)

    private fun match(
        title: String,
        metadata: List<String>,
        normalizedQuery: String,
        tokens: List<String>
    ): SearchMatch? {
        val titleLower = title.lowercase(Locale.ROOT)
        val metadataLower = metadata.joinToString(" ").lowercase(Locale.ROOT)
        val combined = if (metadataLower.isEmpty()) titleLower else "$titleLower $metadataLower"
        if (tokens.any { it !in combined }) return null

        val allInTitle = tokens.all { it in titleLower }
        val relevance = when {
            titleLower == normalizedQuery -> AidenSearchRelevance.EXACT
            titleLower.startsWith(normalizedQuery) -> AidenSearchRelevance.PREFIX
            tokens.all { containsWordPrefix(titleLower, it) } -> AidenSearchRelevance.WORD_PREFIX
            allInTitle || titleLower.contains(normalizedQuery) -> AidenSearchRelevance.SUBSTRING
            tokens.any { it in titleLower } -> AidenSearchRelevance.SUBSTRING
            else -> AidenSearchRelevance.METADATA
        }
        val highlight = if (relevance == AidenSearchRelevance.METADATA) {
            null
        } else {
            highlightRange(title, normalizedQuery, tokens)
        }
        return SearchMatch(relevance, highlight)
    }

    private fun containsWordPrefix(haystack: String, token: String): Boolean {
        if (token.isEmpty()) return false
        var index = haystack.indexOf(token)
        while (index >= 0) {
            if (index == 0 || !haystack[index - 1].isLetterOrDigit()) return true
            index = haystack.indexOf(token, index + 1)
        }
        return false
    }

    private fun highlightRange(title: String, normalizedQuery: String, tokens: List<String>): IntRange? {
        val direct = title.indexOf(normalizedQuery, ignoreCase = true)
        if (direct >= 0) {
            val end = (direct + normalizedQuery.length).coerceAtMost(title.length)
            if (end > direct) return direct until end
        }
        var bestStart = -1
        var bestLength = 0
        for (token in tokens) {
            val index = title.indexOf(token, ignoreCase = true)
            if (index >= 0 && (bestStart == -1 || index < bestStart)) {
                bestStart = index
                bestLength = token.length
            }
        }
        return if (bestStart >= 0) bestStart until (bestStart + bestLength).coerceAtMost(title.length) else null
    }
}

@Serializable
private data class AidenRecentSearchesSnapshot(
    val queries: List<String> = emptyList()
)

/**
 * Remembers recent search queries across launches, newest first. Duplicates are
 * collapsed case-insensitively and the list is capped at [MAX_RECENT]. Writes
 * happen off the main thread on the injected [ioDispatcher].
 */
class AidenRecentSearchesStore(
    private val storageDir: File,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val maxEntries: Int = MAX_RECENT
) {
    private val json = Json { ignoreUnknownKeys = true }
    private val storeFile = File(storageDir, "recent_searches.json")
    private val writeLock = Any()
    private val mutex = Mutex()
    private val loaded = CompletableDeferred<Unit>()
    private val scope = CoroutineScope(SupervisorJob() + ioDispatcher)
    private val _recentSearches = MutableStateFlow<List<String>>(emptyList())
    val recentSearches: StateFlow<List<String>> = _recentSearches.asStateFlow()
    private var isLoaded = false
    private var hasLocalMutation = false
    private var clearedBeforeLoad = false

    init {
        scope.launch {
            try {
                val disk = readFromDisk()
                mutex.withLock {
                    isLoaded = true
                    if (disk != null && !clearedBeforeLoad) {
                        val current = _recentSearches.value
                        _recentSearches.value = if (hasLocalMutation) {
                            normalizeList(current + disk)
                        } else {
                            normalizeList(disk)
                        }
                    }
                    if (hasLocalMutation) persist(_recentSearches.value)
                }
            } finally {
                loaded.complete(Unit)
            }
        }
    }

    /** Waits for the initial disk read to finish. */
    suspend fun awaitLoaded() {
        loaded.await()
    }

    private fun readFromDisk(): List<String>? {
        if (!storeFile.exists() || storeFile.length() > MAXIMUM_BYTES) return null
        return try {
            json.decodeFromString<AidenRecentSearchesSnapshot>(storeFile.readText(Charsets.UTF_8)).queries
        } catch (_: Exception) {
            // A corrupt or unreadable file is treated as an empty history.
            null
        }
    }

    private val limit: Int get() = maxEntries.coerceAtLeast(1)

    private fun normalizeList(queries: List<String>): List<String> {
        val seen = HashSet<String>()
        val result = ArrayList<String>()
        for (raw in queries) {
            val query = normalizeQuery(raw)
            if (query.isEmpty()) continue
            val key = query.lowercase(Locale.ROOT)
            if (seen.add(key)) {
                result += query
                if (result.size == limit) break
            }
        }
        return result
    }

    private fun normalizeQuery(raw: String): String =
        raw.trim().split(WHITESPACE).filter { it.isNotEmpty() }.joinToString(" ")

    /** Adds [query] at the front, removing any earlier case-insensitive duplicate. */
    suspend fun add(query: String) {
        val normalized = normalizeQuery(query)
        if (normalized.isEmpty()) return
        mutex.withLock {
            val key = normalized.lowercase(Locale.ROOT)
            val updated = (listOf(normalized) + _recentSearches.value.filterNot {
                it.lowercase(Locale.ROOT) == key
            }).take(limit)
            _recentSearches.value = updated
            hasLocalMutation = true
            if (isLoaded) persist(updated)
        }
    }

    /** Alias for [add], used when a search is submitted or a result is opened. */
    suspend fun record(query: String) = add(query)

    /** Removes one query, case-insensitively, keeping the rest in order. */
    suspend fun remove(query: String) {
        val key = normalizeQuery(query).lowercase(Locale.ROOT)
        if (key.isEmpty()) return
        mutex.withLock {
            val updated = _recentSearches.value.filterNot { it.lowercase(Locale.ROOT) == key }
            if (updated == _recentSearches.value) return
            _recentSearches.value = updated
            hasLocalMutation = true
            if (isLoaded) persist(updated)
        }
    }

    suspend fun clearOne(query: String) = remove(query)

    /** Clears the whole recent-search history. */
    suspend fun clear() {
        mutex.withLock {
            _recentSearches.value = emptyList()
            hasLocalMutation = true
            clearedBeforeLoad = true
            if (isLoaded) persist(emptyList())
        }
    }

    suspend fun clearAll() = clear()

    fun currentSearches(): List<String> = _recentSearches.value

    private suspend fun persist(entries: List<String>) {
        withContext(ioDispatcher) {
            synchronized(writeLock) {
                try {
                    val encoded = json.encodeToString(AidenRecentSearchesSnapshot(entries))
                    if (encoded.toByteArray(Charsets.UTF_8).size > MAXIMUM_BYTES) return@synchronized
                    storageDir.mkdirs()
                    val tempFile = File.createTempFile("recent_searches.", ".tmp", storageDir)
                    try {
                        tempFile.writeText(encoded, Charsets.UTF_8)
                        try {
                            Files.move(
                                tempFile.toPath(),
                                storeFile.toPath(),
                                StandardCopyOption.ATOMIC_MOVE,
                                StandardCopyOption.REPLACE_EXISTING
                            )
                        } catch (_: AtomicMoveNotSupportedException) {
                            Files.move(
                                tempFile.toPath(),
                                storeFile.toPath(),
                                StandardCopyOption.REPLACE_EXISTING
                            )
                        }
                    } finally {
                        if (tempFile.exists()) tempFile.delete()
                    }
                } catch (_: Exception) {
                    // Persistence failure leaves the in-memory history usable.
                }
            }
        }
    }

    companion object {
        const val MAX_RECENT = 8
        const val MAXIMUM_BYTES = 64L * 1024L
        private val WHITESPACE = Regex("\\s+")
    }
}
