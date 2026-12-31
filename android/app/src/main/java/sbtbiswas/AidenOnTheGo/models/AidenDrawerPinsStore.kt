package sbtbiswas.AidenOnTheGo.models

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
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import java.io.File
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption

/** What kind of destination is pinned in the navigation drawer, matching iOS `AidenDrawerPin.Kind`. */
@Serializable
enum class AidenDrawerPinKind {
    @SerialName("bot")
    BOT,

    @SerialName("workspace")
    WORKSPACE
}

/**
 * A Bot or workspace pinned to the navigation drawer. Device-local: pins are
 * never sent to a computer, and they are distinct from the Inbox's chat pins.
 */
@Serializable
data class AidenDrawerPin(
    val kind: AidenDrawerPinKind,
    val instanceId: String,
    val deviceId: String,
    val objectId: String
) {
    /** Host-scoped route matching iOS `AidenDrawerPin.route`. */
    val route: AidenAppRouteV3
        get() = when (kind) {
            AidenDrawerPinKind.BOT -> AidenAppRouteV3.bot(instanceId, deviceId, objectId)
            AidenDrawerPinKind.WORKSPACE -> AidenAppRouteV3.workspace(instanceId, deviceId, objectId)
        }

    /** Stable identity across recompositions and persisted snapshots. */
    val storageKey: String
        get() = "${kind.name}|${AidenAppRouteV3.storageKey(instanceId, deviceId, objectId)}"

    fun isValid(): Boolean =
        AidenAppRouteV3.isSafeId(instanceId) &&
            AidenAppRouteV3.isSafeId(deviceId) &&
            AidenAppRouteV3.isSafeId(objectId)

    companion object {
        fun bot(instanceId: String, deviceId: String, botId: String): AidenDrawerPin =
            AidenDrawerPin(
                kind = AidenDrawerPinKind.BOT,
                instanceId = instanceId,
                deviceId = deviceId,
                objectId = botId
            )

        fun workspace(instanceId: String, deviceId: String, workspaceId: String): AidenDrawerPin =
            AidenDrawerPin(
                kind = AidenDrawerPinKind.WORKSPACE,
                instanceId = instanceId,
                deviceId = deviceId,
                objectId = workspaceId
            )
    }
}

/**
 * One resolved pin row rendered in the drawer's Pinned section, matching iOS
 * `AidenDrawerPinnedItem`.
 */
data class AidenDrawerPinRow(
    val pin: AidenDrawerPin,
    val name: String,
    val isOnline: Boolean = true,
    val botAvatar: AidenBotAvatarView? = null,
    val needsYou: Boolean = false
)

@Serializable
private data class AidenDrawerPinsSnapshot(
    val pins: List<AidenDrawerPin> = emptyList()
)

/**
 * Persists the drawer's pinned Bots and workspaces in `aiden.drawer-pins.v1.json`.
 *
 * All file reads and writes run off the main thread on [ioDispatcher] (`Dispatchers.IO` by
 * default). Pins stay in pin order, duplicates are dropped, corrupt or oversized files fall back
 * cleanly to empty, and unpairing or re-pairing a machine prunes stale pins via
 * [pruneRemovedInstallations].
 */
class AidenDrawerPinsStore(
    private val storageDir: File,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO
) {
    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
        prettyPrint = false
    }
    private val storeFile = File(storageDir, FILE_NAME)
    private val mutex = Mutex()
    private val writeLock = Any()
    private val loaded = CompletableDeferred<Unit>()
    private val scope = CoroutineScope(SupervisorJob() + ioDispatcher)

    private val _pins = MutableStateFlow<List<AidenDrawerPin>>(emptyList())
    val pins: StateFlow<List<AidenDrawerPin>> = _pins.asStateFlow()

    private var isLoaded = false
    private var hasLocalMutation = false

    init {
        scope.launch {
            try {
                val disk = readFromDisk()
                mutex.withLock {
                    isLoaded = true
                    if (disk != null) {
                        _pins.value = if (hasLocalMutation) {
                            normalize(_pins.value)
                        } else {
                            normalize(disk)
                        }
                    }
                    if (hasLocalMutation) {
                        persist(_pins.value)
                    }
                }
            } finally {
                loaded.complete(Unit)
            }
        }
    }

    /** Waits for the initial disk load to finish. */
    suspend fun awaitLoaded() {
        loaded.await()
    }

    /** Returns whether [pin] is currently pinned. */
    fun isPinned(pin: AidenDrawerPin): Boolean = _pins.value.contains(pin)

    /**
     * Pins [pin] at the end if absent, or unpins it if present.
     * Returns `true` when [pin] is pinned after the call, `false` otherwise.
     */
    suspend fun togglePin(pin: AidenDrawerPin): Boolean {
        if (!pin.isValid()) return false
        awaitLoaded()
        return mutex.withLock {
            val current = _pins.value
            val index = current.indexOf(pin)
            val next = if (index >= 0) {
                current.toMutableList().also { it.removeAt(index) }
            } else {
                normalize(current + pin)
            }
            _pins.value = next
            hasLocalMutation = true
            persist(next)
            index < 0
        }
    }

    /** Removes [pin] if present. Returns `true` if a pin was removed. */
    suspend fun unpin(pin: AidenDrawerPin): Boolean {
        awaitLoaded()
        return mutex.withLock {
            val current = _pins.value
            if (pin !in current) return@withLock false
            val next = current.filterNot { it == pin }
            _pins.value = next
            hasLocalMutation = true
            persist(next)
            true
        }
    }

    /**
     * Drops every pin whose `(instanceId, deviceId)` no longer matches any paired installation
     * in [installations], matching iOS's host-scoped pairing lifecycle.
     */
    suspend fun pruneRemovedInstallations(installations: List<AidenInstallation>): List<AidenDrawerPin> {
        awaitLoaded()
        val livePairings = installations.mapTo(HashSet()) { it.instanceId to it.deviceId }
        return mutex.withLock {
            val current = _pins.value
            val kept = current.filter { (it.instanceId to it.deviceId) in livePairings }
            if (kept == current) return@withLock current
            _pins.value = kept
            hasLocalMutation = true
            persist(kept)
            kept
        }
    }

    /** Drops every pin belonging to an unpaired machine [instanceId]. */
    suspend fun purge(instanceId: String): List<AidenDrawerPin> {
        awaitLoaded()
        return mutex.withLock {
            val current = _pins.value
            val kept = current.filterNot { it.instanceId == instanceId }
            if (kept == current) return@withLock current
            _pins.value = kept
            hasLocalMutation = true
            persist(kept)
            kept
        }
    }

    private fun normalize(input: List<AidenDrawerPin>): List<AidenDrawerPin> {
        val seen = LinkedHashSet<AidenDrawerPin>()
        val result = ArrayList<AidenDrawerPin>(minOf(input.size, MAX_PINS))
        for (pin in input) {
            if (!pin.isValid()) continue
            if (seen.add(pin)) {
                result += pin
                if (result.size == MAX_PINS) break
            }
        }
        return result
    }

    private fun readFromDisk(): List<AidenDrawerPin>? {
        if (!storeFile.exists() || storeFile.length() <= 0L || storeFile.length() > MAX_BYTES) {
            return null
        }
        return try {
            val text = storeFile.readText(Charsets.UTF_8)
            json.decodeFromString<AidenDrawerPinsSnapshot>(text).pins
        } catch (_: Exception) {
            null
        }
    }

    private suspend fun persist(entries: List<AidenDrawerPin>) {
        withContext(ioDispatcher) {
            synchronized(writeLock) {
                try {
                    if (entries.isEmpty()) {
                        if (storeFile.exists()) storeFile.delete()
                        return@synchronized
                    }
                    val encoded = json.encodeToString(AidenDrawerPinsSnapshot(entries))
                    if (encoded.toByteArray(Charsets.UTF_8).size > MAX_BYTES) return@synchronized
                    storageDir.mkdirs()
                    val tempFile = File.createTempFile("drawer_pins.", ".tmp", storageDir)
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
                    // Persistence failure leaves the in-memory pins usable.
                }
            }
        }
    }

    companion object {
        const val FILE_NAME = "aiden.drawer-pins.v1.json"
        const val MAX_PINS = 64
        const val MAX_BYTES = 128L * 1024L
    }
}
