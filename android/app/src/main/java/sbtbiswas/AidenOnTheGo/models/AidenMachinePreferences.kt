package sbtbiswas.AidenOnTheGo.models

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.descriptors.nullable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import java.io.File
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption

/**
 * Phone-local presentation choices for one paired machine: the person's custom nickname, the
 * machine kind, its pixel-art finish and whether the Inbox hides it. Never sent to the machine.
 *
 * The serialized keys match iOS `AidenMachinePreferences` (`nameOverride`, `symbol`, `color`,
 * `isHidden`) so older saved values keep loading.
 */
@Serializable
data class AidenMachineAppearancePref(
    @Serializable(with = AidenStoredMachineNameSerializer::class)
    val nameOverride: String? = null,
    @SerialName("symbol")
    @Serializable(with = AidenStoredMachineKindSerializer::class)
    val kind: AidenMachineKind = AidenMachineKind.IMAC,
    @SerialName("color")
    @Serializable(with = AidenStoredMachineFinishSerializer::class)
    val finish: AidenMachineFinish = AidenMachineFinish.SILVER,
    @Serializable(with = AidenStoredMachineBoolSerializer::class)
    val isHidden: Boolean = false
) {
    /** The custom nickname, as iOS calls `nameOverride`. */
    val nickname: String? get() = nameOverride
}

/**
 * Everything the phone remembers about how its paired machines look and which one new work
 * prefers by default. [defaultRunOnInstanceId] is the paired machine the Run on sheet preselects.
 */
@Serializable
data class AidenMachinePreferencesSnapshot(
    val machines: Map<String, AidenMachineAppearancePref> = emptyMap(),
    val defaultRunOnInstanceId: String? = null
) {
    /** Alias for [machines], matching iOS's dictionary of preferences. */
    val preferences: Map<String, AidenMachineAppearancePref> get() = machines

    /** The saved appearance for one machine, without assigning one to an unseen machine. */
    fun saved(instanceId: String): AidenMachineAppearancePref? = machines[instanceId]

    /** Alias for [saved]. */
    operator fun get(instanceId: String): AidenMachineAppearancePref? = machines[instanceId]

    /** Alias for [defaultRunOnInstanceId]. */
    val defaultRunOn: String? get() = defaultRunOnInstanceId
}

/**
 * Phone-local machine names, kinds, finishes and the default Run on computer, keyed by instance
 * ID, persisted to a small JSON file. Reads come from [snapshot]; disk reads and writes happen on
 * [Dispatchers.IO] (or the injected dispatcher), serialized through one actor so writes can never
 * reorder or leave a half-written file.
 *
 * Mirrors iOS `AidenMachinePreferencesStore`, including the least-worn finish assignment for a
 * machine seen for the first time and the persisted assignment.
 */
class AidenMachinePreferencesStore(
    private val storageDir: File,
    ioDispatcher: CoroutineDispatcher = Dispatchers.IO
) {
    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
        explicitNulls = false
        prettyPrint = true
    }
    private val storeFile = File(storageDir, FILE_NAME)
    private val _snapshot = MutableStateFlow(AidenMachinePreferencesSnapshot())
    val snapshot: StateFlow<AidenMachinePreferencesSnapshot> = _snapshot.asStateFlow()

    private val locallyTouched = mutableSetOf<String>()
    private val removedInstanceIds = mutableSetOf<String>()
    private var retainedInstanceIds: Set<String>? = null
    private val pendingAcks = mutableSetOf<CompletableDeferred<Unit>>()
    private var defaultRunOnTouched = false
    @Volatile
    private var closed = false

    private val persistRequests = Channel<PersistRequest>(Channel.UNLIMITED)
    private val loaded = CompletableDeferred<Unit>()
    private val scope = CoroutineScope(SupervisorJob() + ioDispatcher)

    init {
        scope.launch {
            try {
                val disk = readFromDisk()
                synchronized(this@AidenMachinePreferencesStore) {
                    if (disk != null && !closed) {
                        val current = _snapshot.value
                        val retained = retainedInstanceIds
                        val mergedMachines = disk.machines.filterKeys { key ->
                            key !in locallyTouched && key !in removedInstanceIds &&
                                (retained?.contains(key) ?: true)
                        } + current.machines
                        val currentDefault = current.defaultRunOnInstanceId
                        val diskDefault = disk.defaultRunOnInstanceId
                            ?.takeUnless { it in removedInstanceIds }
                            ?.takeIf { retained?.contains(it) ?: true }
                        val mergedDefault = if (defaultRunOnTouched) {
                            currentDefault
                        } else {
                            currentDefault ?: diskDefault
                        }
                        _snapshot.value = AidenMachinePreferencesSnapshot(
                            machines = mergedMachines,
                            defaultRunOnInstanceId = mergedDefault
                        )
                    }
                }
                loaded.complete(Unit)
                for (request in persistRequests) {
                    val toWrite = synchronized(this@AidenMachinePreferencesStore) { _snapshot.value }
                    writeToDisk(toWrite)
                    request.ack?.complete(Unit)
                }
            } finally {
                loaded.complete(Unit)
                drainPersistRequests()
                completePendingAcks()
            }
        }
    }

    /** Waits for the initial disk read to finish. */
    suspend fun awaitLoaded() {
        loaded.await()
    }

    /** Waits until every change made before this call has been written to disk. */
    suspend fun flush() {
        loaded.await()
        val ack = CompletableDeferred<Unit>()
        synchronized(this) {
            if (closed) return
            if (persistRequests.trySend(PersistRequest(ack)).isFailure) return
            pendingAcks.add(ack)
        }
        try {
            ack.await()
        } finally {
            synchronized(this) { pendingAcks.remove(ack) }
        }
    }

    /**
     * Returns the stored preferences. A machine seen for the first time is assigned the finish
     * the fewest stored machines wear, earliest in [AidenMachineFinish.assignmentOrder] on a tie,
     * so the first eleven are all different and the twelfth starts the order again. The assignment
     * is persisted so it stays stable.
     */
    @Synchronized
    fun preferences(instanceId: String): AidenMachineAppearancePref {
        val current = _snapshot.value
        current.machines[instanceId]?.let { return it }
        val worn = current.machines.values.groupingBy { it.finish }.eachCount()
        val order = AidenMachineFinish.assignmentOrder
        val fewest = order.minOfOrNull { worn[it] ?: 0 } ?: 0
        val finish = order.firstOrNull { (worn[it] ?: 0) == fewest } ?: AidenMachineFinish.BLUE
        val created = AidenMachineAppearancePref(finish = finish)
        _snapshot.value = current.copy(machines = current.machines + (instanceId to created))
        locallyTouched.add(instanceId)
        removedInstanceIds.remove(instanceId)
        enqueuePersist()
        return created
    }

    /** What is saved for a machine, without assigning anything to one seen for the first time. */
    fun saved(instanceId: String): AidenMachineAppearancePref? = _snapshot.value.machines[instanceId]

    /** Whether the person hid the machine from the Inbox. Assigns nothing. */
    fun isHidden(instanceId: String): Boolean = saved(instanceId)?.isHidden ?: false

    /** Applies [transform] to one machine's preferences, trimming a blank nickname to null. */
    @Synchronized
    fun update(
        instanceId: String,
        transform: (AidenMachineAppearancePref) -> AidenMachineAppearancePref
    ) {
        val baseline = preferences(instanceId)
        val transformed = transform(baseline)
        val trimmed = transformed.nameOverride?.trim()
        val updated = transformed.copy(nameOverride = trimmed?.takeIf { it.isNotEmpty() })
        val current = _snapshot.value
        if (current.machines[instanceId] == updated) return
        _snapshot.value = current.copy(machines = current.machines + (instanceId to updated))
        locallyTouched.add(instanceId)
        removedInstanceIds.remove(instanceId)
        enqueuePersist()
    }

    /** Replaces one machine's preferences directly. */
    @Synchronized
    fun setAppearance(instanceId: String, preference: AidenMachineAppearancePref) {
        update(instanceId) { preference }
    }

    /** Removes one machine's appearance; clears it as the default Run on computer when it was. */
    @Synchronized
    fun remove(instanceId: String) {
        val current = _snapshot.value
        locallyTouched.add(instanceId)
        removedInstanceIds.add(instanceId)
        val hadMachine = current.machines.containsKey(instanceId)
        val hadDefault = current.defaultRunOnInstanceId == instanceId
        if (hadDefault) defaultRunOnTouched = true
        if (hadMachine || hadDefault) {
            _snapshot.value = current.copy(
                machines = if (hadMachine) current.machines - instanceId else current.machines,
                defaultRunOnInstanceId = if (hadDefault) null else current.defaultRunOnInstanceId
            )
        }
        enqueuePersist()
    }

    /** Prunes every machine not in [validInstanceIds] from memory and the next persisted snapshot. */
    @Synchronized
    fun retainOnly(validInstanceIds: Set<String>) {
        val valid = validInstanceIds.toSet()
        val hadRetained = retainedInstanceIds
        retainedInstanceIds = valid
        val current = _snapshot.value
        val removed = current.machines.keys.filter { it !in valid }
        val currentDefault = current.defaultRunOnInstanceId
        val prunedDefault = currentDefault?.takeIf { it in valid }
        removed.forEach {
            locallyTouched.add(it)
            removedInstanceIds.add(it)
        }
        val changedInMemory = removed.isNotEmpty() || prunedDefault != currentDefault
        if (changedInMemory) {
            if (prunedDefault != currentDefault) defaultRunOnTouched = true
            _snapshot.value = current.copy(
                machines = if (removed.isNotEmpty()) current.machines.filterKeys { it in valid } else current.machines,
                defaultRunOnInstanceId = prunedDefault
            )
        }
        if (changedInMemory || !loaded.isCompleted || hadRetained != valid) enqueuePersist()
    }

    /** The paired machine the Run on sheet preselects, or null for none. */
    fun defaultRunOnInstanceId(): String? = _snapshot.value.defaultRunOnInstanceId

    /** Sets or clears the default Run on computer. */
    @Synchronized
    fun setDefaultRunOn(instanceId: String?) {
        val normalized = instanceId?.takeIf { it.isNotBlank() }
        val current = _snapshot.value
        if (current.defaultRunOnInstanceId == normalized) return
        _snapshot.value = current.copy(defaultRunOnInstanceId = normalized)
        defaultRunOnTouched = true
        enqueuePersist()
    }

    /** Alias for [setDefaultRunOn], named after the stored field. */
    fun setDefaultRunOnInstanceId(instanceId: String?) = setDefaultRunOn(instanceId)

    /** Stops the writer actor. Call [flush] first to guarantee pending edits reached disk. */
    fun close() {
        synchronized(this) {
            if (closed) return
            closed = true
        }
        completePendingAcks()
        persistRequests.close()
        loaded.complete(Unit)
        drainPersistRequests()
        scope.cancel()
    }

    private fun completePendingAcks() {
        val acks = synchronized(this) {
            pendingAcks.toList().also { pendingAcks.clear() }
        }
        acks.forEach { it.complete(Unit) }
    }

    private fun drainPersistRequests() {
        while (true) {
            val request = persistRequests.tryReceive().getOrNull() ?: break
            request.ack?.complete(Unit)
        }
    }

    private fun enqueuePersist() {
        if (!closed) persistRequests.trySend(PersistRequest(null))
    }

    private fun readFromDisk(): AidenMachinePreferencesSnapshot? {
        if (!storeFile.exists() || storeFile.length() > MAXIMUM_BYTES) return null
        return try {
            json.decodeFromString<AidenMachinePreferencesSnapshot>(storeFile.readText(Charsets.UTF_8))
        } catch (_: Exception) {
            null
        }
    }

    private fun writeToDisk(snapshot: AidenMachinePreferencesSnapshot) {
        try {
            val encoded = json.encodeToString(snapshot)
            if (encoded.toByteArray(Charsets.UTF_8).size > MAXIMUM_BYTES) return
            storageDir.mkdirs()
            val temporary = File.createTempFile("machine_preferences.", ".tmp", storageDir)
            try {
                temporary.writeText(encoded, Charsets.UTF_8)
                try {
                    Files.move(
                        temporary.toPath(),
                        storeFile.toPath(),
                        StandardCopyOption.ATOMIC_MOVE,
                        StandardCopyOption.REPLACE_EXISTING
                    )
                } catch (_: AtomicMoveNotSupportedException) {
                    Files.move(
                        temporary.toPath(),
                        storeFile.toPath(),
                        StandardCopyOption.REPLACE_EXISTING
                    )
                }
            } finally {
                if (temporary.exists()) temporary.delete()
            }
        } catch (_: Exception) {
        }
    }

    private class PersistRequest(val ack: CompletableDeferred<Unit>?)

    private companion object {
        const val FILE_NAME = "machine_preferences.json"
        const val MAXIMUM_BYTES = 256L * 1024L
    }
}

private fun Decoder.lenientString(): String? {
    if (this is JsonDecoder) {
        val element = decodeJsonElement()
        return (element as? JsonPrimitive)?.takeIf { it.isString }?.content
    }
    return runCatching { decodeString() }.getOrNull()
}

private object AidenStoredMachineNameSerializer : KSerializer<String?> {
    @OptIn(ExperimentalSerializationApi::class)
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("AidenStoredMachineName", PrimitiveKind.STRING).nullable

    @OptIn(ExperimentalSerializationApi::class)
    override fun serialize(encoder: Encoder, value: String?) {
        if (value == null) encoder.encodeNull() else encoder.encodeString(value)
    }

    override fun deserialize(decoder: Decoder): String? = decoder.lenientString()
}

private object AidenStoredMachineKindSerializer : KSerializer<AidenMachineKind> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("AidenStoredMachineKind", PrimitiveKind.STRING)

    override fun serialize(encoder: Encoder, value: AidenMachineKind) {
        encoder.encodeString(value.rawValue)
    }

    override fun deserialize(decoder: Decoder): AidenMachineKind =
        AidenMachineKind.fromStored(decoder.lenientString().orEmpty())
}

private object AidenStoredMachineFinishSerializer : KSerializer<AidenMachineFinish> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("AidenStoredMachineFinish", PrimitiveKind.STRING)

    override fun serialize(encoder: Encoder, value: AidenMachineFinish) {
        encoder.encodeString(value.rawValue)
    }

    override fun deserialize(decoder: Decoder): AidenMachineFinish =
        AidenMachineFinish.fromStored(decoder.lenientString().orEmpty())
}

private object AidenStoredMachineBoolSerializer : KSerializer<Boolean> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("AidenStoredMachineBool", PrimitiveKind.BOOLEAN)

    override fun serialize(encoder: Encoder, value: Boolean) {
        encoder.encodeBoolean(value)
    }

    override fun deserialize(decoder: Decoder): Boolean {
        if (decoder is JsonDecoder) {
            val element = decoder.decodeJsonElement() as? JsonPrimitive ?: return false
            if (element.isString) return false
            return element.booleanOrNull ?: false
        }
        return runCatching { decoder.decodeBoolean() }.getOrDefault(false)
    }
}
