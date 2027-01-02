package sbtbiswas.AidenOnTheGo.features.remote

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlin.coroutines.coroutineContext
import sbtbiswas.AidenOnTheGo.protocol.AidenInboxHintDomain
import sbtbiswas.AidenOnTheGo.protocol.AidenInboxHintEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToLong
import kotlin.random.Random

/** How much a machine matters to the Inbox right now (iOS `AidenInboxPollRole`). */
enum class AidenInboxPollRole {
    /** The Inbox is showing, and this is the machine with a chat open or the only one. */
    FOCUSED,

    /** The Inbox is showing, and this is one of several machines. */
    BACKGROUND,

    /** The Inbox is not showing. */
    INBOX_HIDDEN
}

/**
 * How often the Inbox reads each machine (spec, "Feed"), ported from iOS
 * `AidenInboxPollPolicy`. Revision 74 machines whose `inbox:events` hint stream
 * is live and healthy relax timer polling to [HINT_STREAM_SAFETY_HEARTBEAT_SECONDS].
 */
object AidenInboxPollPolicy {
    /** One page can miss an old row that needs the person, so a cold start reads
     * up to this many, stopping at a page with no such row. */
    const val COLD_START_PAGE_LIMIT = 3

    /** The most a delay stretches, so machines don't all fire together. */
    val JITTER_RANGE: ClosedFloatingPointRange<Double> = 0.0..0.2

    /** Reads of the workspace list for one unknown id while the machine answers 5xx. */
    const val WORKSPACE_READ_LIMIT = 3

    /** Safety heartbeat while a machine's `inbox:events` hint stream is live with no failures. */
    const val HINT_STREAM_SAFETY_HEARTBEAT_SECONDS = 120.0

    /** Hint stream reconnect backoff cap (matches iOS `sleepHintBackoff`). */
    const val HINT_BACKOFF_MAX_SECONDS = 30.0

    /** Longest hint stream backoff exponent (1, 2, 4, 8, 16, 30 seconds). */
    const val HINT_BACKOFF_MAX_EXPONENT = 5

    /** Domains that wake the Inbox poller, as on iOS (`inboxRelevantHintDomains`). */
    val INBOX_RELEVANT_DOMAINS: Set<AidenInboxHintDomain> = setOf(
        AidenInboxHintDomain.CHATS,
        AidenInboxHintDomain.BOTS,
        AidenInboxHintDomain.WORKSPACES,
        AidenInboxHintDomain.RUNS
    )

    fun clampJitter(jitter: Double): Double =
        min(max(jitter, JITTER_RANGE.start), JITTER_RANGE.endInclusive)

    /**
     * Failures replace the role's delay rather than add to it. `jitter`
     * multiplies by `1 + jitter`, and is held to [JITTER_RANGE].
     */
    fun delaySeconds(role: AidenInboxPollRole, failures: Int, jitter: Double): Double {
        val seconds: Double = when {
            failures <= 0 -> when (role) {
                AidenInboxPollRole.FOCUSED -> 15.0
                AidenInboxPollRole.BACKGROUND -> 30.0
                AidenInboxPollRole.INBOX_HIDDEN -> 60.0
            }
            failures == 1 -> 30.0
            failures == 2 -> 60.0
            failures == 3 -> 120.0
            else -> 300.0
        }
        return seconds * (1.0 + clampJitter(jitter))
    }

    fun delayMillis(role: AidenInboxPollRole, failures: Int, jitter: Double): Long =
        (delaySeconds(role, failures, jitter) * 1_000.0).roundToLong()

    /** Delay while the revision 74 hint stream is connected and the poller has no failures. */
    fun hintSafetyHeartbeatMillis(jitter: Double): Long =
        (HINT_STREAM_SAFETY_HEARTBEAT_SECONDS * 1_000.0 * (1.0 + clampJitter(jitter))).roundToLong()

    /** Exponential reconnect backoff: 1, 2, 4, 8, 16, then 30 seconds. */
    fun hintBackoffMillis(failures: Int): Long {
        val exponent = min(max(failures - 1, 0), HINT_BACKOFF_MAX_EXPONENT)
        val seconds = min(HINT_BACKOFF_MAX_SECONDS, 2.0.pow(exponent.toDouble()))
        return (seconds * 1_000.0).roundToLong()
    }

    /** The poll role for one machine (iOS `AidenUnifiedInboxStore.role(of:)`). */
    fun role(isInboxVisible: Boolean, isFocusedMachine: Boolean, machineCount: Int): AidenInboxPollRole = when {
        !isInboxVisible -> AidenInboxPollRole.INBOX_HIDDEN
        isFocusedMachine || machineCount <= 1 -> AidenInboxPollRole.FOCUSED
        else -> AidenInboxPollRole.BACKGROUND
    }
}

/**
 * Opens `GET /inbox/events` for one paired machine. Revision 74 wires this
 * straight to `AidenRemoteClient.inboxEvents()`: `{ instanceId -> client.inboxEvents() }`.
 */
fun interface AidenInboxEventsSource {
    fun events(instanceId: String): Flow<AidenInboxHintEvent>

    companion object {
        fun of(flow: Flow<AidenInboxHintEvent>): AidenInboxEventsSource =
            AidenInboxEventsSource { _ -> flow }
    }
}

/**
 * Keeps one revision 74 `inbox:events` hint stream open while the app is in the
 * foreground, tracking readiness and reconnecting with the shared exponential
 * backoff. Domain hints are coalesced into [invalidations] so Inbox, Bots,
 * Workspaces, Runs, Models, Schedules, Keep Awake and Routine Feed refresh
 * immediately on host changes while timer polling relaxes to a 120 s safety
 * heartbeat.
 *
 * Call [start] / [switchHost] on a foregrounded host, [pause] / [resume] with
 * scene lifecycle, and [stop] (or [unpair]) when the host list changes.
 */
class AidenInboxHintController(
    private val scope: CoroutineScope,
    private val source: AidenInboxEventsSource,
    private val jitter: () -> Double = {
        Random.nextDouble(AidenInboxPollPolicy.JITTER_RANGE.start, AidenInboxPollPolicy.JITTER_RANGE.endInclusive)
    },
    private val coalesceMillis: Long = DEFAULT_COALESCE_MILLIS,
    private val onInvalidated: ((Set<AidenInboxHintDomain>) -> Unit)? = null,
    /** The host keeps no hint history: glue can run a catch-up refresh on each `ready` frame. */
    private val onReady: (() -> Unit)? = null
) {
    private val lock = Any()
    private var generation = 0L
    private var loopJob: Job? = null
    private var coalesceJob: Job? = null
    private val pendingDomains = LinkedHashSet<AidenInboxHintDomain>()

    private val _isHintStreamConnected = MutableStateFlow(false)
    val isHintStreamConnected: StateFlow<Boolean> = _isHintStreamConnected.asStateFlow()

    private val _isForeground = MutableStateFlow(false)
    val isForeground: StateFlow<Boolean> = _isForeground.asStateFlow()

    private val _activeInstanceId = MutableStateFlow<String?>(null)
    val activeInstanceId: StateFlow<String?> = _activeInstanceId.asStateFlow()

    private val _hintStreamFailures = MutableStateFlow(0)
    val hintStreamFailures: StateFlow<Int> = _hintStreamFailures.asStateFlow()

    /** A 403/404/revocation refused the stream: retry only after a host or grant change. */
    private val _isHintStreamRefused = MutableStateFlow(false)
    val isHintStreamRefused: StateFlow<Boolean> = _isHintStreamRefused.asStateFlow()

    private val _invalidations = MutableSharedFlow<Set<AidenInboxHintDomain>>(extraBufferCapacity = 32)
    val invalidations: SharedFlow<Set<AidenInboxHintDomain>> = _invalidations.asSharedFlow()

    /** Starts following [instanceId]'s hint stream from the foreground. Repeating it is harmless. */
    fun start(instanceId: String) {
        var job: Job? = null
        synchronized(lock) {
            if (_activeInstanceId.value == instanceId && _isForeground.value && loopJob?.isActive == true) return
            job = beginLocked(instanceId)
        }
        job?.start()
    }

    /** Switches to another paired host: the old stream is cancelled and its pending hints dropped. */
    fun switchHost(instanceId: String) {
        var job: Job? = null
        synchronized(lock) {
            if (_activeInstanceId.value == instanceId && _isForeground.value && loopJob?.isActive == true) return
            job = beginLocked(instanceId)
        }
        job?.start()
    }

    /** Backgrounding pauses the stream without forgetting [activeInstanceId], ready for [resume]. */
    fun pause() {
        synchronized(lock) {
            _isForeground.value = false
            cancelJobsLocked()
            generation++
            _isHintStreamConnected.value = false
            _hintStreamFailures.value = 0
        }
    }

    /** Returning to the foreground reopens the active host's stream immediately. */
    fun resume() {
        var job: Job? = null
        synchronized(lock) {
            val instanceId = _activeInstanceId.value ?: return
            if (_isForeground.value && loopJob?.isActive == true) return
            _isForeground.value = true
            if (_isHintStreamRefused.value) return
            val nextGeneration = ++generation
            _isHintStreamConnected.value = false
            _hintStreamFailures.value = 0
            pendingDomains.clear()
            val next = scope.launch(start = CoroutineStart.LAZY) { loop(instanceId, nextGeneration) }
            loopJob = next
            job = next
        }
        job?.start()
    }

    /** Stops following the current host (screen gone, host switched, or unpaired). */
    fun stop() {
        synchronized(lock) {
            _activeInstanceId.value = null
            _isForeground.value = false
            _isHintStreamConnected.value = false
            _hintStreamFailures.value = 0
            _isHintStreamRefused.value = false
            cancelJobsLocked()
            generation++
        }
    }

    /** Unpairing the host ends the hint stream and clears all refusal/backoff state. */
    fun unpair() = stop()

    /**
     * How long the caller's poller should wait before reading [role]'s machine:
     * the 120 s safety heartbeat while the hint stream is live and healthy, or
     * the role's standard/backoff delay with jitter.
     */
    fun pollDelayMillis(role: AidenInboxPollRole, failures: Int = _hintStreamFailures.value): Long {
        val draw = jitter()
        return if (_isHintStreamConnected.value && failures == 0) {
            AidenInboxPollPolicy.hintSafetyHeartbeatMillis(draw)
        } else {
            AidenInboxPollPolicy.delayMillis(role, failures, draw)
        }
    }

    private fun beginLocked(instanceId: String): Job {
        cancelJobsLocked()
        val nextGeneration = ++generation
        _activeInstanceId.value = instanceId
        _isForeground.value = true
        _isHintStreamConnected.value = false
        _hintStreamFailures.value = 0
        _isHintStreamRefused.value = false
        pendingDomains.clear()
        val next = scope.launch(start = CoroutineStart.LAZY) { loop(instanceId, nextGeneration) }
        loopJob = next
        return next
    }

    private fun cancelJobsLocked() {
        loopJob?.cancel()
        loopJob = null
        coalesceJob?.cancel()
        coalesceJob = null
        pendingDomains.clear()
    }

    private fun isCurrent(gen: Long): Boolean = synchronized(lock) {
        gen == generation && _isForeground.value && _activeInstanceId.value != null
    }

    private fun setConnected(gen: Long, connected: Boolean) {
        synchronized(lock) {
            if (gen == generation) _isHintStreamConnected.value = connected
        }
    }

    private fun publishFailures(gen: Long, failures: Int) {
        synchronized(lock) {
            if (gen == generation) _hintStreamFailures.value = failures
        }
    }

    private suspend fun loop(instanceId: String, gen: Long) {
        var failures = 0
        while (isCurrent(gen)) {
            var receivedReady = false
            var refused = false
            try {
                source.events(instanceId).collect { event ->
                    if (!isCurrent(gen)) return@collect
                    when (event) {
                        AidenInboxHintEvent.Ready -> {
                            receivedReady = true
                            failures = 0
                            publishFailures(gen, 0)
                            setConnected(gen, true)
                            onReady?.let { callback -> runCatching { callback() } }
                        }
                        is AidenInboxHintEvent.Hint -> enqueue(gen, event.domains)
                    }
                }
            } catch (error: CancellationException) {
                setConnected(gen, false)
                throw error
            } catch (error: Exception) {
                if (!isCurrent(gen)) return
                refused = isHintStreamRefusal(error)
            }
            if (!isCurrent(gen)) return
            setConnected(gen, false)
            if (refused) {
                synchronized(lock) {
                    if (gen == generation) _isHintStreamRefused.value = true
                }
                return
            }
            // A clean close after `ready` still retries on the first backoff step (1 s).
            failures = if (receivedReady) maxOf(failures, 1) else failures + 1
            publishFailures(gen, failures)
            delay(AidenInboxPollPolicy.hintBackoffMillis(failures))
        }
    }

    private fun isHintStreamRefusal(error: Throwable): Boolean = when (error) {
        AidenRemoteClientException.MissingCredential,
        AidenRemoteClientException.InstallationChanged -> true
        is AidenRemoteClientException.Server ->
            error.isCredentialRevoked || error.statusCode == 403 || error.statusCode == 404
        is AidenRemoteClientException.UnexpectedStatus -> error.statusCode == 403 || error.statusCode == 404
        else -> false
    }

    private fun enqueue(gen: Long, domains: List<AidenInboxHintDomain>) {
        if (domains.isEmpty()) return
        var job: Job? = null
        synchronized(lock) {
            if (gen != generation || !_isForeground.value) return
            pendingDomains.addAll(domains)
            if (coalesceJob?.isActive == true) return
            val next = scope.launch(start = CoroutineStart.LAZY) { flush(gen) }
            coalesceJob = next
            job = next
        }
        job?.start()
    }

    private suspend fun flush(gen: Long) {
        delay(coalesceMillis)
        val batch: Set<AidenInboxHintDomain> = synchronized(lock) {
            val currentJob = coroutineContext[Job]
            if (coalesceJob === currentJob) {
                coalesceJob = null
            }
            if (gen != generation || pendingDomains.isEmpty()) return
            val snapshot = LinkedHashSet(pendingDomains)
            pendingDomains.clear()
            snapshot
        }
        if (batch.isEmpty()) return
        _invalidations.emit(batch)
        onInvalidated?.let { callback -> runCatching { callback(batch) } }
    }

    companion object {
        /** Matches the host's per-subscriber debounce window (`AIDEN_REMOTE_INBOX_HINT_DEBOUNCE_MS`). */
        const val DEFAULT_COALESCE_MILLIS = 150L
    }
}
