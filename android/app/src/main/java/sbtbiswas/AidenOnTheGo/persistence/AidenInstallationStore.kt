package sbtbiswas.AidenOnTheGo.persistence

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import sbtbiswas.AidenOnTheGo.auth.AidenSecureStore
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairingIdentity
import sbtbiswas.AidenOnTheGo.features.remote.pairing
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenPairingExchange
import sbtbiswas.AidenOnTheGo.models.AidenPairingTrust
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import java.io.File
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.time.Instant

@Serializable
private data class InstallationsPersistenceModel(
    val installations: List<AidenInstallation>,
    val activeInstallationId: String?
)

class AidenInstallationStore(
    private val storageDir: File,
    val secureStore: AidenSecureStore,
    @OptIn(ExperimentalCoroutinesApi::class)
    private val persistenceDispatcher: CoroutineDispatcher = Dispatchers.IO.limitedParallelism(1)
) {
    private val json = Json { ignoreUnknownKeys = true; prettyPrint = true }
    private val storeFile = File(storageDir, "installations.json")
    private val stateLock = Any()
    private val diskWriteLock = Any()

    private val _installations = MutableStateFlow<List<AidenInstallation>>(emptyList())
    val installations: StateFlow<List<AidenInstallation>> = _installations.asStateFlow()

    private val _activeInstallationId = MutableStateFlow<String?>(null)
    val activeInstallationId: StateFlow<String?> = _activeInstallationId.asStateFlow()

    val activeInstallation: AidenInstallation?
        get() = synchronized(stateLock) {
            _activeInstallationId.value?.let { id -> _installations.value.firstOrNull { it.id == id } }
        }

    init {
        load()
    }

    @Synchronized
    private fun load() {
        if (!storeFile.exists()) return
        try {
            val content = storeFile.readText(Charsets.UTF_8)
            val model = json.decodeFromString<InstallationsPersistenceModel>(content)
            synchronized(stateLock) {
                _installations.value = model.installations
                _activeInstallationId.value = model.activeInstallationId ?: model.installations.firstOrNull()?.id
            }
        } catch (_: Exception) {
            // Error loading, retain default empty
        }
    }

    /**
     * Captures the latest installations and active id under [diskWriteLock]
     * and writes them atomically before releasing it. A delayed IO-lane write
     * therefore cannot snapshot stale state or overwrite a newer save().
     */
    private fun writeSnapshotToDisk() {
        synchronized(diskWriteLock) {
            try {
                val model = synchronized(stateLock) {
                    InstallationsPersistenceModel(_installations.value, _activeInstallationId.value)
                }
                storageDir.mkdirs()
                val content = json.encodeToString(model)
                val tempFile = File.createTempFile("installations.", ".tmp", storageDir)
                try {
                    tempFile.writeText(content, Charsets.UTF_8)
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
                    if (tempFile.exists()) {
                        tempFile.delete()
                    }
                }
            } catch (_: Exception) {}
        }
    }

    @Synchronized
    private fun save() {
        writeSnapshotToDisk()
    }

    private suspend fun persistOnIoLane() {
        withContext(persistenceDispatcher) {
            writeSnapshotToDisk()
        }
    }

    fun addInstallation(
        exchange: AidenPairingExchange,
        trust: AidenPairingTrust?
    ): AidenInstallation {
        val installation = AidenInstallation(
            instanceId = exchange.instanceId,
            deviceId = exchange.deviceId,
            name = exchange.displayName ?: "Aiden desktop",
            endpoint = exchange.endpoint,
            serverSpkiSha256 = exchange.serverSpkiSha256,
            pairingTrust = trust,
            credentialScope = AidenInstallation.makeCredentialScope(exchange.instanceId, exchange.deviceId),
            deviceCapabilities = exchange.capabilities,
            serverCapabilities = exchange.capabilities,
            createdAt = Instant.now(),
            lastConnectedAt = Instant.now()
        )

        val replaced = synchronized(stateLock) { _installations.value.firstOrNull { it.id == installation.id } }
        replaced?.let {
            AidenBotWatchJournalStore(secureStore).purge(it.instanceId, it.deviceId, it.createdAt)
            AidenBotWatchJournalStore(secureStore, "bot-open-work").purge(it.instanceId, it.deviceId, it.createdAt)
            AidenBotWatchJournalStore(secureStore, "bot-routine-controls", 1088).purge(it.instanceId, it.deviceId, it.createdAt)
            AidenBotWatchJournalStore(secureStore, "bot-peers", 1088).purge(it.instanceId, it.deviceId, it.createdAt)
        }
        secureStore.setCredential(installation.credentialScope, exchange.credential)

        synchronized(stateLock) {
            _installations.value = _installations.value.filter { it.id != installation.id } + installation
            _activeInstallationId.value = installation.id
        }
        save()
        return installation
    }

    fun setActiveInstallation(id: String?) {
        val updated = synchronized(stateLock) {
            if (id == null || _installations.value.any { it.id == id }) {
                _activeInstallationId.value = id
                true
            } else {
                false
            }
        }
        if (updated) save()
    }

    fun removeInstallation(id: String) {
        val target = synchronized(stateLock) {
            val found = _installations.value.firstOrNull { it.id == id } ?: return
            _installations.value = _installations.value.filter { it.id != id }
            if (_activeInstallationId.value == id) {
                _activeInstallationId.value = _installations.value.firstOrNull()?.id
            }
            found
        }
        AidenBotWatchJournalStore(secureStore).purge(target.instanceId, target.deviceId, target.createdAt)
        AidenBotWatchJournalStore(secureStore, "bot-open-work").purge(target.instanceId, target.deviceId, target.createdAt)
        AidenBotWatchJournalStore(secureStore, "bot-routine-controls", 1088).purge(target.instanceId, target.deviceId, target.createdAt)
        AidenBotWatchJournalStore(secureStore, "bot-peers", 1088).purge(target.instanceId, target.deviceId, target.createdAt)
        secureStore.removeCredential(target.credentialScope)
        save()
    }

    private fun applyServerCapabilitiesInMemory(
        instanceId: String,
        serverCapabilities: List<AidenRemoteCapability>,
        serverName: String?,
        deviceCapabilities: List<AidenRemoteCapability>,
        serverFeatures: List<String>?,
        expectedPairing: AidenPairingIdentity? = null
    ): Boolean = synchronized(stateLock) {
        val list = _installations.value.toMutableList()
        val index = list.indexOfFirst {
            it.instanceId == instanceId && (expectedPairing == null || it.pairing == expectedPairing)
        }
        if (index == -1) return@synchronized false
        val item = list[index]
        // /server's capabilities is the device's exact grant list and may
        // narrow. Drops are narrowing-only here; grants are added solely by
        // the negotiation path below. Narrowing first keeps the stored
        // model's serverCapabilities superset invariant valid when the
        // server withdraws a grant.
        val refreshedDeviceGrants = deviceCapabilities.toSet()
        val updated = item.copy(
            deviceCapabilities = item.deviceCapabilities.filter { refreshedDeviceGrants.contains(it) },
            serverCapabilities = serverCapabilities,
            name = serverName ?: item.name,
            lastConnectedAt = Instant.now(),
            serverFeatures = serverFeatures ?: item.serverFeatures
        )
        list[index] = updated
        _installations.value = list
        true
    }

    fun updateServerCapabilities(
        instanceId: String,
        serverCapabilities: List<AidenRemoteCapability>,
        serverName: String?,
        deviceCapabilities: List<AidenRemoteCapability>,
        /** The features `/server` announced; null keeps the ones stored. */
        serverFeatures: List<String>? = null,
        expectedPairing: AidenPairingIdentity? = null
    ) {
        if (applyServerCapabilitiesInMemory(
                instanceId,
                serverCapabilities,
                serverName,
                deviceCapabilities,
                serverFeatures,
                expectedPairing
            )
        ) {
            save()
        }
    }

    /**
     * Updates `_installations.value` once in memory on the caller's thread,
     * then persists `installations.json` on the serialized `Dispatchers.IO` lane.
     */
    suspend fun updateServerCapabilitiesAsync(
        instanceId: String,
        serverCapabilities: List<AidenRemoteCapability>,
        serverName: String?,
        deviceCapabilities: List<AidenRemoteCapability>,
        serverFeatures: List<String>? = null,
        expectedPairing: AidenPairingIdentity? = null
    ) {
        if (applyServerCapabilitiesInMemory(
                instanceId,
                serverCapabilities,
                serverName,
                deviceCapabilities,
                serverFeatures,
                expectedPairing
            )
        ) {
            persistOnIoLane()
        }
    }

    /**
     * Atomically updates both `/server` metadata and negotiated device
     * capabilities in a single `_installations.value` memory assignment, then
     * persists `installations.json` on the serialized `Dispatchers.IO` lane via
     * temporary file write and atomic rename.
     */
    suspend fun updateNegotiatedCapabilities(
        instanceId: String,
        serverCapabilities: List<AidenRemoteCapability>,
        serverName: String?,
        deviceCapabilities: List<AidenRemoteCapability>,
        negotiatedCapabilities: List<AidenRemoteCapability>,
        serverFeatures: List<String>? = null,
        expectedPairing: AidenPairingIdentity? = null
    ): Boolean {
        val applied = synchronized(stateLock) {
            val list = _installations.value.toMutableList()
            val index = list.indexOfFirst {
                it.instanceId == instanceId && (expectedPairing == null || it.pairing == expectedPairing)
            }
            if (index == -1) return@synchronized false
            val item = list[index]
            val refreshedDeviceGrants = deviceCapabilities.toSet()
            val narrowedDeviceCapabilities = item.deviceCapabilities.filter { refreshedDeviceGrants.contains(it) }
            val negotiable = AidenRemoteCapability.NEGOTIABLE.toSet()
            val negotiatedValid =
                negotiatedCapabilities.toSet().size == negotiatedCapabilities.size &&
                    serverCapabilities.containsAll(negotiatedCapabilities) &&
                    refreshedDeviceGrants.containsAll(negotiatedCapabilities) &&
                    (!negotiatedCapabilities.contains(AidenRemoteCapability.BOT_WRITE) ||
                        negotiatedCapabilities.contains(AidenRemoteCapability.BOT_READ)) &&
                    (narrowedDeviceCapabilities.toSet() - negotiable == negotiatedCapabilities.toSet() - negotiable)

            if (!negotiatedValid) return@synchronized false
            val updated = item.copy(
                deviceCapabilities = negotiatedCapabilities,
                serverCapabilities = serverCapabilities,
                name = serverName ?: item.name,
                lastConnectedAt = Instant.now(),
                serverFeatures = serverFeatures ?: item.serverFeatures
            )
            list[index] = updated
            _installations.value = list
            true
        }
        if (!applied) return false
        persistOnIoLane()
        return true
    }

    fun updateDeviceCapabilities(
        instanceId: String,
        deviceCapabilities: List<AidenRemoteCapability>
    ) {
        val updated = synchronized(stateLock) {
            val list = _installations.value.toMutableList()
            val index = list.indexOfFirst { it.instanceId == instanceId }
            if (index == -1) return@synchronized false
            val item = list[index]
            // A non-null serverCapabilities list is authoritative. Do not persist
            // a grant until the server has advertised it after negotiation.
            if (item.serverCapabilities != null && !item.serverCapabilities!!.containsAll(deviceCapabilities)) {
                return@synchronized false
            }
            // The negotiation route can only add progress grants; a response that
            // drops or widens unrelated authority is contract-invalid. Reject it
            // instead of persisting different non-progress authority.
            val progress = AidenRemoteCapability.NEGOTIABLE.toSet()
            if (item.deviceCapabilities.toSet() - progress != deviceCapabilities.toSet() - progress) {
                return@synchronized false
            }
            list[index] = item.copy(deviceCapabilities = deviceCapabilities)
            _installations.value = list
            true
        }
        if (updated) save()
    }

    fun getCredential(installation: AidenInstallation): String? {
        return secureStore.getCredential(installation.credentialScope)
    }
}
