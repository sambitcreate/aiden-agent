package sbtbiswas.AidenOnTheGo.features.workspaces

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.models.AidenKeepAwakeStatus
import sbtbiswas.AidenOnTheGo.models.AidenServerHost
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotCache
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode

/** A computer's keep-awake route (contract revision 71). */
interface AidenKeepAwakeTransport {
    suspend fun keepAwake(): AidenKeepAwakeStatus

    suspend fun updateKeepAwake(revision: String, enabled: Boolean): AidenKeepAwakeStatus
}

class AidenRemoteClientKeepAwakeTransport(
    private val client: AidenRemoteClient
) : AidenKeepAwakeTransport {
    override suspend fun keepAwake(): AidenKeepAwakeStatus = client.keepAwake()

    override suspend fun updateKeepAwake(revision: String, enabled: Boolean): AidenKeepAwakeStatus =
        client.updateKeepAwake(revision, enabled)
}

/** Whether a computer can be asked about keep-awake before any request. */
object AidenKeepAwakeAccess {
    /**
     * A host older than revision 71 has no `host`; `aiden serve` has no
     * keep-awake route. Both leave the switch out.
     */
    fun canAsk(host: AidenServerHost?, isOnline: Boolean, canReadSchedule: Boolean): Boolean =
        isOnline && host != null && !host.isHeadlessServer && canReadSchedule

    fun canChange(
        host: AidenServerHost?,
        isOnline: Boolean,
        canReadSchedule: Boolean,
        canWriteSchedule: Boolean
    ): Boolean = canAsk(host, isOnline, canReadSchedule) && canWriteSchedule
}

data class AidenKeepAwakeState(
    val status: AidenKeepAwakeStatus? = null,
    /** The value being saved, shown in place of [status] until the computer answers. */
    val pendingEnabled: Boolean? = null,
    val errorMessage: String? = null,
    /** A read is running and nothing is known yet. */
    val isLoading: Boolean = false,
    /** The computer has no keep-awake route, or can't keep itself awake. */
    val isUnavailable: Boolean = false
) {
    /** What the switch shows: the value being saved, else the computer's, else null while loading. */
    val isOn: Boolean? get() = pendingEnabled ?: status?.enabled

    /** The row is shown while the first read runs and once the computer says it can keep itself awake. */
    val showsRow: Boolean
        get() = when {
            isUnavailable -> false
            status != null -> status.supported
            else -> isLoading
        }

    /** The computer is holding itself awake right now, when it can tell. */
    val isHoldingAwake: Boolean
        get() {
            val current = status ?: return false
            return current.supported && current.active == true
        }

    val isSaving: Boolean get() = pendingEnabled != null
}

/**
 * The Computer page's keep-awake switch (concept 22). It belongs to one
 * computer at a time: another computer starts from the loading switch. A flip
 * shows at once and is saved on a task the page doesn't own, so going Back
 * never cancels it; only the computer's refusal puts the switch back.
 *
 * The switch shows only where the computer can keep itself awake. A host older
 * than revision 71 has no route, and `aiden serve` answers 404, so both leave
 * the row out instead of offering a switch that can't work.
 */
class AidenKeepAwakeController(
    private val snapshotCache: AidenReadSnapshotCache? = null,
    saveScope: CoroutineScope? = null,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val canPersist: () -> Boolean = { true }
) {
    private val ownsSaveScope = saveScope == null
    private val saveScope: CoroutineScope =
        saveScope ?: CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val _state = MutableStateFlow(AidenKeepAwakeState())
    val state: StateFlow<AidenKeepAwakeState> = _state.asStateFlow()

    val current: AidenKeepAwakeState get() = _state.value

    private var computerId: String? = null
    private var deviceId: String? = null
    private var hasComputer = false

    /** Bumped when the computer changes: an answer for the old one is dropped. */
    private var computerGeneration = 0

    /** Bumped by each write: a read that started before it is older than the write. */
    private var writeGeneration = 0

    /** Bumped by each read, so only the newest read settles [AidenKeepAwakeState.isLoading]. */
    private var readGeneration = 0

    var saveTask: Job? = null
        private set

    /** Stops the internal save scope and any in-flight save; safe to call more than once. */
    fun close() {
        saveTask?.cancel()
        saveTask = null
        if (ownsSaveScope) saveScope.cancel()
    }

    /**
     * Reads [computerId]'s setting. Null transport means the computer can't be
     * asked (offline, or a host that has no route): the row is left out unless
     * a saved setting from an earlier read is already available.
     */
    suspend fun load(
        computerId: String?,
        deviceId: String? = null,
        transport: AidenKeepAwakeTransport?
    ) {
        adopt(computerId, deviceId)
        val computer = computerGeneration
        val writes = writeGeneration
        val cache = snapshotCache
        if (_state.value.status == null && cache != null && computerId != null && deviceId != null) {
            val key = snapshotKey(deviceId)
            val cached = withContext(ioDispatcher) {
                cache.load(computerId, key, AidenKeepAwakeStatus.serializer())
            }
            if (cached != null && computer == computerGeneration && writes == writeGeneration &&
                _state.value.pendingEnabled == null
            ) {
                _state.update { it.copy(status = cached, isUnavailable = !cached.supported) }
            }
        }
        if (transport == null) {
            if (_state.value.status == null) _state.update { it.copy(isUnavailable = true) }
            _state.update { it.copy(isLoading = false) }
            return
        }
        readGeneration += 1
        val read = readGeneration
        if (_state.value.status == null) _state.update { it.copy(isLoading = true) }
        try {
            val loaded = transport.keepAwake()
            if (computer == computerGeneration && writes == writeGeneration && _state.value.pendingEnabled == null) {
                _state.update { it.copy(status = loaded, isUnavailable = !loaded.supported) }
                persistSnapshot(loaded, computerId, deviceId)
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Throwable) {
            if (computer != computerGeneration) return
            if (isMissingRoute(error)) {
                _state.update { it.copy(status = null, isUnavailable = true) }
                removeSnapshot(computerId, deviceId)
                return
            }
            // A failed re-read keeps the value already on screen; a first
            // read that fails leaves the row out rather than offer a switch
            // with no value.
            if (_state.value.status == null) _state.update { it.copy(isUnavailable = true) }
        } finally {
            if (computer == computerGeneration && read == readGeneration) {
                _state.update { it.copy(isLoading = false) }
            }
        }
    }

    /**
     * Flips the switch at once and saves it. Returns the save, or null when
     * nothing was sent (no value yet, a save already running, no change).
     */
    fun setEnabled(enabled: Boolean, transport: AidenKeepAwakeTransport?): Job? {
        val currentStatus = _state.value.status
        if (currentStatus == null || !currentStatus.supported ||
            _state.value.pendingEnabled != null || currentStatus.enabled == enabled
        ) {
            return null
        }
        if (transport == null) {
            _state.update { it.copy(errorMessage = NOT_CONNECTED) }
            return null
        }
        _state.update { it.copy(pendingEnabled = enabled, errorMessage = null) }
        writeGeneration += 1
        val computer = computerGeneration
        // Not tied to the page: going Back must not cancel a change the switch
        // already shows.
        val job = saveScope.launch(start = CoroutineStart.LAZY) {
            save(enabled, currentStatus, computer, transport)
        }
        saveTask = job
        job.start()
        return job
    }

    private suspend fun save(
        enabled: Boolean,
        current: AidenKeepAwakeStatus,
        computer: Int,
        transport: AidenKeepAwakeTransport
    ) {
        try {
            val saved = transport.updateKeepAwake(current.revision, enabled)
            if (computer != computerGeneration) return
            _state.update { it.copy(status = saved, pendingEnabled = null, isUnavailable = !saved.supported) }
            persistSnapshot(saved, computerId, deviceId)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Throwable) {
            if (computer != computerGeneration) return
            when {
                isRevisionConflict(error) -> {
                    // Changed on the computer since this page read it: show what
                    // the computer holds now and say so, rather than overwrite it.
                    val fresh = reread(computer, transport)
                    if (computer != computerGeneration) return
                    settle(
                        fresh = fresh,
                        over = current,
                        message = if (fresh == null) CHANGED_ELSEWHERE_UNREAD else CHANGED_ELSEWHERE
                    )
                    if (fresh != null) persistSnapshot(fresh, computerId, deviceId)
                }
                isMissingRoute(error) -> {
                    _state.update {
                        it.copy(pendingEnabled = null, status = null, isUnavailable = true)
                    }
                    removeSnapshot(computerId, deviceId)
                }
                isRefusal(error) -> {
                    // The computer answered no: it kept what it had.
                    _state.update {
                        it.copy(pendingEnabled = null, status = current, errorMessage = COULD_NOT_SAVE)
                    }
                }
                else -> {
                    // No answer (a timeout, a dropped connection, a stop): the
                    // write may have landed. Ask the computer rather than guess,
                    // and say it failed only when the computer doesn't hold the
                    // new value.
                    val fresh = reread(computer, transport)
                    if (computer != computerGeneration) return
                    settle(
                        fresh = fresh,
                        over = current,
                        message = if (fresh?.enabled == enabled) null else COULD_NOT_SAVE
                    )
                    if (fresh != null) persistSnapshot(fresh, computerId, deviceId)
                }
            }
        } finally {
            if (computer == computerGeneration) saveTask = null
        }
    }

    private suspend fun reread(computer: Int, transport: AidenKeepAwakeTransport): AidenKeepAwakeStatus? {
        if (computer != computerGeneration) return null
        return try {
            transport.keepAwake()
        } catch (error: CancellationException) {
            throw error
        } catch (_: Throwable) {
            null
        }
    }

    /** Shows what the computer holds, or the value from before the flip when it couldn't be read. */
    private fun settle(fresh: AidenKeepAwakeStatus?, over: AidenKeepAwakeStatus, message: String?) {
        _state.update {
            it.copy(
                status = fresh ?: over,
                pendingEnabled = null,
                isUnavailable = fresh?.let { loaded -> !loaded.supported } ?: false,
                errorMessage = message
            )
        }
    }

    private fun adopt(id: String?, nextDeviceId: String?) {
        if (hasComputer && id == computerId && nextDeviceId == deviceId) return
        hasComputer = true
        computerId = id
        deviceId = nextDeviceId
        computerGeneration += 1
        _state.value = AidenKeepAwakeState()
        saveTask = null
    }

    private suspend fun persistSnapshot(
        status: AidenKeepAwakeStatus,
        computerId: String?,
        deviceId: String?
    ) {
        val cache = snapshotCache ?: return
        if (computerId == null || deviceId == null) return
        if (!canPersist()) return
        val key = snapshotKey(deviceId)
        withContext(ioDispatcher) {
            if (canPersist()) {
                cache.store(computerId, key, status, AidenKeepAwakeStatus.serializer())
            }
        }
    }

    private suspend fun removeSnapshot(computerId: String?, deviceId: String?) {
        val cache = snapshotCache ?: return
        if (computerId == null || deviceId == null) return
        val key = snapshotKey(deviceId)
        withContext(ioDispatcher) {
            cache.remove(computerId, key)
        }
    }

    companion object {
        const val SNAPSHOT_KEY = "keep-awake"

        fun snapshotKey(deviceId: String): String = "$SNAPSHOT_KEY\u0000$deviceId"

        const val COULD_NOT_SAVE = "Couldn't change keep-awake. Try again."
        const val CHANGED_ELSEWHERE =
            "Keep-awake changed on the computer. It shows the computer's setting now."
        const val CHANGED_ELSEWHERE_UNREAD =
            "Keep-awake changed on the computer. Open this page again to see it."
        const val NOT_CONNECTED = "Connect to this computer to change keep-awake."

        /** The computer answered with a status: it read the write and refused it. */
        fun isRefusal(error: Throwable): Boolean =
            error is AidenRemoteClientException.Server ||
                error is AidenRemoteClientException.UnexpectedStatus

        /** A 404: the computer has no keep-awake route. */
        fun isMissingRoute(error: Throwable): Boolean = when (error) {
            is AidenRemoteClientException.Server -> error.statusCode == 404
            is AidenRemoteClientException.UnexpectedStatus -> error.statusCode == 404
            else -> false
        }

        fun isRevisionConflict(error: Throwable): Boolean =
            error is AidenRemoteClientException.Server &&
                error.statusCode == 409 &&
                error.body.code == AidenRemoteErrorCode.REVISION_CONFLICT
    }
}
