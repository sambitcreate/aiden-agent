package sbtbiswas.AidenOnTheGo.features.remote

import androidx.annotation.PluralsRes
import androidx.annotation.StringRes
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.supervisorScope
import kotlin.coroutines.coroutineContext
import okhttp3.OkHttpClient
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenInbox
import sbtbiswas.AidenOnTheGo.models.AidenInboxSection
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeController
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenRemoteClientKeepAwakeTransport
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotCache
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import java.time.Instant
import java.util.concurrent.atomic.AtomicInteger

/**
 * The ordered snapshot of one paired machine's live connection, as the Computers, Run on and
 * Inbox surfaces read it. [needsYouCount] counts chats in the Inbox's Needs you section plus
 * Bots that need the person, matching iOS `AidenUnifiedInbox.needsYouCount`; [activeRunCount]
 * counts working chats plus running Bots that aren't waiting on the person.
 */
data class AidenHostSummaryState(
    val instanceId: String,
    val installation: AidenInstallation,
    val pairing: AidenPairingIdentity,
    val connectionState: AidenConnectionState,
    val connectionIssue: AidenConnectionIssue?,
    val serverInfo: AidenServer?,
    val workspaces: List<AidenWorkspace>,
    val chats: List<AidenChatSummary>,
    val bots: List<AidenBotSummary>,
    val needsYouCount: Int,
    val activeRunCount: Int,
    val isRevoked: Boolean = false,
    val keepAwakeState: AidenKeepAwakeState = AidenKeepAwakeState(),
    val keepAwakeEnabled: Boolean = keepAwakeState.isOn == true
) {
    /** Alias matching the iOS connection property name. */
    val server: AidenServer? get() = serverInfo

    /** The paired name, before the phone-local nickname override. */
    val name: String get() = installation.name

    /** True only when the machine answered and has not been revoked. */
    val isOnline: Boolean
        get() = !isRevoked && connectionState == AidenConnectionState.CONNECTED

    /** True while a new pairing or retry could still reach the machine. */
    val canConnect: Boolean
        get() = !isRevoked && connectionState != AidenConnectionState.NEEDS_PAIRING
}

/**
 * Resource labels for host registry states and machine preferences, for the Computers and
 * Run on surfaces built on top of the registry. Every string in `strings_host_registry.xml`
 * is referenced here so localisation stays in one place.
 */
object AidenHostRegistryLabels {
    @StringRes
    fun statusLabelRes(state: AidenConnectionState, isRevoked: Boolean = false): Int = when {
        isRevoked -> R.string.host_registry_status_revoked
        state == AidenConnectionState.NEEDS_PAIRING -> R.string.host_registry_status_needs_pairing
        state == AidenConnectionState.CONNECTED -> R.string.host_registry_status_online
        state == AidenConnectionState.CONNECTING -> R.string.host_registry_status_connecting
        else -> R.string.host_registry_status_offline
    }

    @PluralsRes val onlineRunningFormatRes: Int = R.plurals.host_registry_status_online_running
    @StringRes val offlineLastSeenFormatRes: Int = R.string.host_registry_status_offline_last_seen
    @StringRes val defaultComputerRes: Int = R.string.host_registry_default_computer
    @StringRes val machineNicknameRes: Int = R.string.host_registry_machine_nickname
    @StringRes val hiddenFromInboxRes: Int = R.string.host_registry_hidden_from_inbox
    @StringRes val runOnTitleRes: Int = R.string.host_registry_run_on_title
    @StringRes val pairAgainRes: Int = R.string.host_registry_pair_again
}

/**
 * One paired machine's live connection: its state, its client, its data, and the generations
 * that make late answers and old pairings go stale.
 *
 * Mirrors iOS `AidenHostConnection` for the Android multi-host engine. Each connection gets its
 * own SPKI-pinned [OkHttpClient] (the same pinned factory [AidenRemoteClient.createOkHttpClient]
 * builds for the single-host coordinator), its own coroutine scope, and its own Inbox hint stream
 * controller. A `httpClientProvider` may replace the transport for demo mode and JVM tests, but
 * production always uses [sbtbiswas.AidenOnTheGo.networking.AidenServerTrust] pinning.
 */
class AidenHostConnection internal constructor(
    installation: AidenInstallation,
    private val installationStore: AidenInstallationStore,
    private val httpClientProvider: ((AidenInstallation) -> OkHttpClient)?,
    connectionDispatcher: CoroutineDispatcher,
    initialForeground: Boolean,
    private val onChange: () -> Unit,
    readSnapshotCache: AidenReadSnapshotCache? = null,
    private val pollRoleProvider: () -> AidenInboxPollRole = { AidenInboxPollRole.FOCUSED }
) {
    val instanceId: String = installation.id

    private val ownsHttpClient: Boolean = httpClientProvider == null

    @Volatile
    var installation: AidenInstallation = installation
        private set

    /** The pairing this connection was created for. A re-pairing retires this connection. */
    val pairing: AidenPairingIdentity = installation.pairing

    private val connectionJob = SupervisorJob()
    private val connectionScope = CoroutineScope(connectionDispatcher + connectionJob)

    @Volatile
    private var clientValue: AidenRemoteClient? = null
    val client: AidenRemoteClient?
        get() = clientValue

    private val _connectionState = MutableStateFlow(AidenConnectionState.CONNECTING)
    val connectionState: StateFlow<AidenConnectionState> = _connectionState.asStateFlow()

    private val _connectionIssue = MutableStateFlow<AidenConnectionIssue?>(null)
    val connectionIssue: StateFlow<AidenConnectionIssue?> = _connectionIssue.asStateFlow()

    private val _serverInfo = MutableStateFlow<AidenServer?>(null)
    val serverInfo: StateFlow<AidenServer?> = _serverInfo.asStateFlow()

    private val _isRevoked = MutableStateFlow(false)
    val isRevoked: StateFlow<Boolean> = _isRevoked.asStateFlow()

    private val _workspaces = MutableStateFlow<List<AidenWorkspace>>(emptyList())
    val workspaces: StateFlow<List<AidenWorkspace>> = _workspaces.asStateFlow()

    private val _hasLoadedWorkspaces = MutableStateFlow(false)
    internal val hasLoadedWorkspaces: StateFlow<Boolean> = _hasLoadedWorkspaces.asStateFlow()

    private val _chats = MutableStateFlow<List<AidenChatSummary>>(emptyList())
    val chats: StateFlow<List<AidenChatSummary>> = _chats.asStateFlow()

    private val _bots = MutableStateFlow<List<AidenBotSummary>>(emptyList())
    val bots: StateFlow<List<AidenBotSummary>> = _bots.asStateFlow()

    /** The machine's own `/server` answer, or null before it first answers. */
    val server: AidenServer? get() = _serverInfo.value

    @Volatile
    private var foreground: Boolean = initialForeground
    val isForeground: Boolean get() = foreground

    @Volatile
    private var closed: Boolean = false
    val isClosed: Boolean get() = closed

    /** Whether this connection's own coroutine scope is still accepting work. */
    val isScopeActive: Boolean get() = connectionJob.isActive

    private val refreshLock = Any()
    private var refreshJob: Job? = null
    private var pendingRefresh: Boolean = false
    private val attemptCounter = AtomicInteger(0)

    private val pollLock = Any()
    private var pollJob: Job? = null
    private val consecutiveRefreshFailures = AtomicInteger(0)

    @Volatile
    private var activeAttempt: Int = 0

    private val clientLock = Any()

    private val httpClientLazy = lazy<OkHttpClient> {
        httpClientProvider?.invoke(installation)
            ?: AidenRemoteClient.createOkHttpClient(
                serverSpkiSha256 = installation.serverSpkiSha256,
                trust = installation.pairingTrust,
                endpoint = installation.endpoint
            )
    }
    private val httpClient: OkHttpClient by httpClientLazy

    /** One pairing-scoped Keep Awake controller, shared by every surface that asks this host. */
    val keepAwakeController: AidenKeepAwakeController = AidenKeepAwakeController(
        snapshotCache = readSnapshotCache,
        saveScope = connectionScope,
        canPersist = { holdsPairing() }
    )
    val keepAwakeState: StateFlow<AidenKeepAwakeState> get() = keepAwakeController.state
    val keepAwakeEnabled: Boolean get() = keepAwakeController.current.isOn == true

    private val hintReadyLock = Any()
    @Volatile
    private var expectInitialHintReady: Boolean = false

    /**
     * The per-host revision 73 `inbox:events` hint stream. It opens only while the connection is
     * connected, `inbox:events` is negotiated and the app is in the foreground; [onForegroundChanged]
     * pauses and resumes it cleanly with the host.
     */
    val inboxHintController: AidenInboxHintController = AidenInboxHintController(
        scope = connectionScope,
        source = AidenInboxEventsSource { requestedInstanceId ->
            val activeClient = clientValue
            if (requestedInstanceId == instanceId && activeClient != null) {
                activeClient.inboxEvents()
            } else {
                flow { throw AidenRemoteClientException.MissingCredential }
            }
        },
        onInvalidated = { domains ->
            if (domains.any { it in AidenInboxPollPolicy.INBOX_RELEVANT_DOMAINS }) {
                launchRefresh()
            }
        },
        onReady = ::handleInboxHintReady
    )

    init {
        connectionScope.launch {
            keepAwakeController.state.collect { onChange() }
        }
        if (foreground) {
            ensurePollLoop()
        }
    }

    /**
     * Re-reads `/server`, workspaces, preferred chat summaries and (when `bot:read` is granted)
     * Bots concurrently; negotiates missing capabilities; persists the server capabilities; and
     * keeps every answer fenced to this pairing and this attempt so a stale or revoked answer can
     * never land after an unpair or re-pair.
     */
    suspend fun refresh() {
        if (closed || _isRevoked.value) return
        val latest = latestInstallation() ?: return
        installation = latest
        val attempt = beginAttempt()
        if (_connectionState.value != AidenConnectionState.CONNECTED) {
            _connectionState.value = AidenConnectionState.CONNECTING
            _connectionIssue.value = null
            onChange()
        }

        val credential = installationStore.getCredential(latest)
        if (credential.isNullOrEmpty()) {
            if (!isAttemptCurrent(attempt)) return
            clientValue = null
            _connectionState.value = AidenConnectionState.NEEDS_PAIRING
            _connectionIssue.value = AidenConnectionIssue.classify(AidenRemoteClientException.MissingCredential)
            stopPollLoop()
            applyHintLifecycle()
            onChange()
            return
        }

        val activeClient = ensureClient(latest, credential)
        if (!isAttemptCurrent(attempt)) return

        val readWorkspaces = hasAccess(latest, AidenRemoteCapability.WORKSPACE_READ)
        val readChats = hasAccess(latest, AidenRemoteCapability.CHAT_READ)
        val readBots = hasAccess(latest, AidenRemoteCapability.BOT_READ)
        val supportsChatSummaries = _serverInfo.value?.supportsChatSummaries
            ?: latest.serverFeatures?.let { it.contains(AidenRemoteProtocol.CHAT_SUMMARIES_FEATURE) }
            ?: true

        try {
            supervisorScope {
                val serverDeferred = async { captureResult { activeClient.server() } }
                val workspacesDeferred: Deferred<Result<List<AidenWorkspace>>>? = if (readWorkspaces) {
                    async { captureResult { activeClient.workspaces() } }
                } else {
                    null
                }
                val chatsDeferred: Deferred<Result<List<AidenChatSummary>>>? = if (readChats) {
                    async { captureResult { fetchPreferredChatSummaries(activeClient, supportsChatSummaries) } }
                } else {
                    null
                }
                val botsDeferred: Deferred<Result<List<AidenBotSummary>>>? = if (readBots) {
                    async { captureResult { activeClient.bots().bots } }
                } else {
                    null
                }

                val serverResult = serverDeferred.await()
                if (serverResult.isFailure) {
                    cancelDataDeferreds(workspacesDeferred, chatsDeferred, botsDeferred)
                    failAttempt(attempt, serverResult.exceptionOrNull() ?: AidenRemoteClientException.InvalidResponse())
                    return@supervisorScope
                }
                val server = serverResult.getOrThrow()
                if (!isAttemptCurrent(attempt)) {
                    cancelDataDeferreds(workspacesDeferred, chatsDeferred, botsDeferred)
                    return@supervisorScope
                }
                if (server.instanceId != instanceId) {
                    cancelDataDeferreds(workspacesDeferred, chatsDeferred, botsDeferred)
                    failAttempt(attempt, AidenRemoteContractException.InvalidPairingExchange)
                    return@supervisorScope
                }

                if (holdsPairing()) {
                    installationStore.updateServerCapabilitiesAsync(
                        instanceId = instanceId,
                        serverCapabilities = server.serverCapabilities ?: server.capabilities,
                        serverName = server.name,
                        deviceCapabilities = server.capabilities,
                        serverFeatures = server.features,
                        expectedPairing = pairing
                    )
                }
                if (!isAttemptCurrent(attempt)) {
                    cancelDataDeferreds(workspacesDeferred, chatsDeferred, botsDeferred)
                    return@supervisorScope
                }
                latestInstallation()?.let { if (it.pairing == pairing) installation = it }

                consecutiveRefreshFailures.set(0)
                _serverInfo.value = server
                _connectionState.value = AidenConnectionState.CONNECTED
                _connectionIssue.value = null
                onChange()

                val workspacesResult = workspacesDeferred?.await()
                val chatsResult = chatsDeferred?.await()
                val botsResult = botsDeferred?.await()
                val revocation = listOfNotNull(workspacesResult, chatsResult, botsResult)
                    .firstNotNullOfOrNull { result ->
                        result.exceptionOrNull()?.takeIf { isCredentialRevocation(it) }
                    }
                if (revocation != null) {
                    revoke(attempt)
                    return@supervisorScope
                }
                if (!isAttemptCurrent(attempt)) return@supervisorScope

                val resolvedWorkspacesResult = if (
                    readWorkspaces &&
                    workspacesResult?.isFailure == true &&
                    !_hasLoadedWorkspaces.value &&
                    isAttemptCurrent(attempt)
                ) {
                    val retryResult = captureResult { activeClient.workspaces() }
                    if (retryResult.exceptionOrNull()?.let(::isCredentialRevocation) == true) {
                        revoke(attempt)
                        return@supervisorScope
                    }
                    if (!isAttemptCurrent(attempt)) return@supervisorScope
                    retryResult
                } else {
                    workspacesResult
                }

                when {
                    !readWorkspaces -> setWorkspaces(emptyList())
                    resolvedWorkspacesResult?.isSuccess == true -> setWorkspaces(resolvedWorkspacesResult.getOrThrow())
                }
                when {
                    !readChats -> setChats(emptyList())
                    chatsResult?.isSuccess == true -> setChats(chatsResult.getOrThrow())
                }
                when {
                    !readBots -> setBots(emptyList())
                    botsResult?.isSuccess == true -> setBots(botsResult.getOrThrow())
                }

                val negotiated = try {
                    aidenNegotiateCapabilities(
                        installationStore = installationStore,
                        client = activeClient,
                        initialServer = server,
                        installationId = latest.id,
                        instanceId = instanceId,
                        isCurrent = { isAttemptCurrent(attempt) },
                        expectedPairing = pairing
                    )
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Throwable) {
                    failAttempt(attempt, error)
                    return@supervisorScope
                }
                if (!isAttemptCurrent(attempt)) return@supervisorScope
                latestInstallation()?.let { if (it.pairing == pairing) installation = it }
                _serverInfo.value = negotiated
                _connectionState.value = AidenConnectionState.CONNECTED
                _connectionIssue.value = null
                if (!inboxHintController.isHintStreamConnected.value) {
                    synchronized(hintReadyLock) { expectInitialHintReady = true }
                }
                applyHintLifecycle()
                ensurePollLoop()
                onChange()
                loadKeepAwakeIfSupported(negotiated, activeClient)
                onChange()
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Throwable) {
            failAttempt(attempt, error)
        }
    }

    /**
     * Pauses this host's hint stream and poll loop on background; on foreground, reopens the
     * hint stream, restarts the poll loop, and triggers a refresh if the host is not connected.
     * Returns the recovery refresh [Job] when one was started or queued.
     */
    fun onForegroundChanged(foreground: Boolean): Job? {
        if (closed) return null
        this.foreground = foreground
        if (!foreground) {
            stopPollLoop()
            inboxHintController.pause()
            return null
        }
        applyHintLifecycle()
        val recoveryJob = if (shouldRefreshWhenNotConnected()) {
            launchRefresh(queueIfRunning = true)
        } else {
            null
        }
        ensurePollLoop()
        return recoveryJob
    }

    /** Adopts a saved record for the same pairing (a renamed host or refreshed capability store). */
    internal fun adopt(installation: AidenInstallation) {
        if (closed || installation.id != instanceId || installation.pairing != pairing) return
        if (this.installation == installation) return
        this.installation = installation
        onChange()
    }

    internal fun shouldRefreshWhenNotConnected(): Boolean =
        !closed &&
            !_isRevoked.value &&
            _connectionState.value != AidenConnectionState.CONNECTED &&
            _connectionState.value != AidenConnectionState.NEEDS_PAIRING

    internal fun onNetworkAvailable(): Job {
        if (!shouldRefreshWhenNotConnected()) return Job().apply { complete() }
        consecutiveRefreshFailures.set(0)
        return launchRefresh(queueIfRunning = true)
    }

    internal fun launchRefresh(queueIfRunning: Boolean = true): Job {
        var toStart: Job? = null
        val active = synchronized(refreshLock) {
            if (closed || _isRevoked.value) return Job().apply { complete() }
            val current = refreshJob
            if (current != null && current.isActive) {
                if (queueIfRunning) pendingRefresh = true
                return current
            }
            pendingRefresh = false
            val job = connectionScope.launch(start = CoroutineStart.LAZY) {
                runRefreshQueue()
            }
            refreshJob = job
            toStart = job
            job
        }
        toStart?.start()
        return active
    }

    private suspend fun runRefreshQueue() {
        val self = coroutineContext[Job]
        try {
            while (true) {
                refresh()
                val runAgain = synchronized(refreshLock) {
                    if (pendingRefresh && !closed && !_isRevoked.value) {
                        pendingRefresh = false
                        true
                    } else {
                        if (refreshJob === self) {
                            refreshJob = null
                        }
                        false
                    }
                }
                if (!runAgain) break
            }
        } finally {
            synchronized(refreshLock) {
                if (refreshJob === self) {
                    refreshJob = null
                    pendingRefresh = false
                }
            }
        }
    }

    private fun ensurePollLoop() {
        var toStart: Job? = null
        synchronized(pollLock) {
            if (closed || !foreground || _isRevoked.value ||
                _connectionState.value == AidenConnectionState.NEEDS_PAIRING
            ) {
                pollJob?.cancel()
                pollJob = null
                return
            }
            if (pollJob?.isActive == true) return
            val job = connectionScope.launch(start = CoroutineStart.LAZY) {
                runPollLoop()
            }
            pollJob = job
            toStart = job
        }
        toStart?.start()
    }

    private fun restartPollLoopIfForeground() {
        var toStart: Job? = null
        synchronized(pollLock) {
            pollJob?.cancel()
            pollJob = null
            if (closed || !foreground || _isRevoked.value ||
                _connectionState.value == AidenConnectionState.NEEDS_PAIRING
            ) {
                return
            }
            val job = connectionScope.launch(start = CoroutineStart.LAZY) {
                runPollLoop()
            }
            pollJob = job
            toStart = job
        }
        toStart?.start()
    }

    private fun stopPollLoop() {
        synchronized(pollLock) {
            pollJob?.cancel()
            pollJob = null
        }
    }

    private suspend fun runPollLoop() {
        val self = coroutineContext[Job]
        try {
            while (!closed && foreground && !_isRevoked.value &&
                _connectionState.value != AidenConnectionState.NEEDS_PAIRING
            ) {
                val failures = maxOf(consecutiveRefreshFailures.get(), inboxHintController.hintStreamFailures.value)
                val delayMs = inboxHintController.pollDelayMillis(pollRoleProvider(), failures)
                delay(delayMs)
                if (closed || !foreground || _isRevoked.value ||
                    _connectionState.value == AidenConnectionState.NEEDS_PAIRING
                ) {
                    break
                }
                launchRefresh(queueIfRunning = false).join()
            }
        } finally {
            synchronized(pollLock) {
                if (pollJob === self) {
                    pollJob = null
                }
            }
        }
    }

    internal fun summary(): AidenHostSummaryState {
        val currentChats = _chats.value
        val currentBots = _bots.value
        val now = Instant.now()
        val chatNeedsYou = currentChats.count { chat ->
            AidenInbox.localPlacement(
                AidenInbox.Signals.of(chat, isOpen = false),
                now = now
            ).section == AidenInboxSection.NEEDS_YOU
        }
        val botNeedsYou = currentBots.count { it.needsPerson() }
        val workingChats = currentChats.count { it.displayRowState == AidenChatRowState.WORKING }
        val runningBots = currentBots.count { it.sessionState == AidenBotSessionState.RUNNING && !it.needsPerson() }
        return AidenHostSummaryState(
            instanceId = instanceId,
            installation = installation,
            pairing = pairing,
            connectionState = _connectionState.value,
            connectionIssue = _connectionIssue.value,
            serverInfo = _serverInfo.value,
            workspaces = _workspaces.value,
            chats = currentChats,
            bots = currentBots,
            needsYouCount = chatNeedsYou + botNeedsYou,
            activeRunCount = workingChats + runningBots,
            isRevoked = _isRevoked.value,
            keepAwakeState = keepAwakeController.current,
            keepAwakeEnabled = keepAwakeController.current.isOn == true
        )
    }

    /** Ends this connection: stops its hint stream, cancels its jobs and closes its client. */
    fun close() {
        synchronized(refreshLock) {
            if (closed) return
            closed = true
            pendingRefresh = false
            refreshJob?.cancel()
            refreshJob = null
        }
        stopPollLoop()
        keepAwakeController.close()
        inboxHintController.unpair()
        connectionScope.cancel()
        if (ownsHttpClient && httpClientLazy.isInitialized()) {
            val http = httpClientLazy.value
            runCatching { http.connectionPool.evictAll() }
            runCatching { http.dispatcher.executorService.shutdown() }
            runCatching { http.cache?.close() }
        }
        clientValue = null
        onChange()
    }

    private fun handleInboxHintReady() {
        val initial = synchronized(hintReadyLock) {
            if (expectInitialHintReady) {
                expectInitialHintReady = false
                true
            } else {
                false
            }
        }
        restartPollLoopIfForeground()
        if (!initial) launchRefresh()
    }

    private suspend fun loadKeepAwakeIfSupported(server: AidenServer, client: AidenRemoteClient) {
        val latest = latestInstallation() ?: return
        if (!holdsPairing()) return
        val canReadSchedules = latest.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_READ)
        if (!AidenKeepAwakeAccess.canAsk(server.host, isOnline = true, canReadSchedules)) return
        keepAwakeController.load(
            computerId = instanceId,
            deviceId = latest.deviceId,
            transport = AidenRemoteClientKeepAwakeTransport(client)
        )
    }

    private fun beginAttempt(): Int {
        val attempt = attemptCounter.incrementAndGet()
        activeAttempt = attempt
        return attempt
    }

    private fun isAttemptCurrent(attempt: Int): Boolean =
        !closed && !_isRevoked.value && attempt == activeAttempt && holdsPairing()

    private fun currentInstallation(): AidenInstallation? =
        installationStore.installations.value.firstOrNull { it.id == instanceId }

    private fun latestInstallation(): AidenInstallation? =
        currentInstallation()?.takeIf { it.pairing == pairing }

    private fun holdsPairing(): Boolean = latestInstallation() != null

    private fun hasAccess(installation: AidenInstallation, capability: AidenRemoteCapability): Boolean =
        installation.deviceCapabilities.contains(capability) &&
            installation.serverCapabilities?.contains(capability) != false

    private fun supportsInboxEvents(): Boolean {
        val latest = latestInstallation() ?: return false
        val capability = AidenRemoteCapability.INBOX_EVENTS
        if (!latest.deviceCapabilities.contains(capability)) return false
        if (latest.serverCapabilities?.contains(capability) != true) return false
        val server = _serverInfo.value ?: return false
        return server.capabilities.contains(capability) &&
            server.serverCapabilities?.contains(capability) == true
    }

    private fun ensureClient(installation: AidenInstallation, credential: String): AidenRemoteClient {
        val existing = clientValue
        if (existing != null && existing.credential == credential) return existing
        return synchronized(clientLock) {
            val current = clientValue
            if (current != null && current.credential == credential) {
                current
            } else {
                AidenRemoteClient(
                    installation = installation,
                    credential = credential,
                    customOkHttpClient = httpClient
                ).also { clientValue = it }
            }
        }
    }

    private suspend fun fetchPreferredChatSummaries(
        client: AidenRemoteClient,
        supportsChatSummaries: Boolean
    ): List<AidenChatSummary> {
        val page = try {
            client.preferredChatSummaryPage(supportsChatSummaries = supportsChatSummaries)
        } catch (error: AidenRemoteClientException.Server) {
            if (supportsChatSummaries && (error.statusCode == 400 || error.statusCode == 404)) {
                client.preferredChatSummaryPage(supportsChatSummaries = false)
            } else {
                throw error
            }
        }
        return page.summaries
    }

    private fun applyHintLifecycle() {
        if (closed || _isRevoked.value) {
            inboxHintController.unpair()
            return
        }
        if (!foreground) {
            inboxHintController.pause()
            return
        }
        if (_connectionState.value != AidenConnectionState.CONNECTED || !supportsInboxEvents()) {
            if (inboxHintController.activeInstanceId.value != null) {
                inboxHintController.stop()
            }
            return
        }
        if (inboxHintController.activeInstanceId.value == instanceId) {
            inboxHintController.resume()
        } else {
            inboxHintController.start(instanceId)
        }
    }

    private fun failAttempt(attempt: Int, error: Throwable) {
        if (!isAttemptCurrent(attempt)) return
        if (isCredentialRevocation(error)) {
            revoke(attempt)
            return
        }
        consecutiveRefreshFailures.incrementAndGet()
        _connectionIssue.value = AidenConnectionIssue.classify(error)
        _connectionState.value = AidenConnectionState.OFFLINE
        applyHintLifecycle()
        restartPollLoopIfForeground()
        onChange()
    }

    private fun revoke(attempt: Int) {
        if (!isAttemptCurrent(attempt)) return
        if (_isRevoked.value) return
        _isRevoked.value = true
        clientValue = null
        _connectionState.value = AidenConnectionState.NEEDS_PAIRING
        _connectionIssue.value = AidenConnectionIssue.classify(AidenRemoteClientException.MissingCredential)
        stopPollLoop()
        inboxHintController.unpair()
        onChange()
    }

    private fun cancelDataDeferreds(
        workspaces: Deferred<Result<List<AidenWorkspace>>>?,
        chats: Deferred<Result<List<AidenChatSummary>>>?,
        bots: Deferred<Result<List<AidenBotSummary>>>?
    ) {
        workspaces?.cancel()
        chats?.cancel()
        bots?.cancel()
    }

    private fun setWorkspaces(list: List<AidenWorkspace>) {
        _hasLoadedWorkspaces.value = true
        _workspaces.value = list
        onChange()
    }

    private fun setChats(list: List<AidenChatSummary>) {
        _chats.value = list
        onChange()
    }

    private fun setBots(list: List<AidenBotSummary>) {
        _bots.value = list
        onChange()
    }

    private suspend fun <T> captureResult(block: suspend () -> T): Result<T> = try {
        Result.success(block())
    } catch (error: CancellationException) {
        throw error
    } catch (error: Throwable) {
        Result.failure(error)
    }

    private fun isCredentialRevocation(error: Throwable): Boolean =
        (error as? AidenRemoteClientException.Server)?.isCredentialRevoked == true
}

private fun AidenBotSummary.needsPerson(): Boolean =
    (issueCount ?: 0) > 0 || needsYou ||
        sessionState == AidenBotSessionState.INTERRUPTED ||
        sessionState == AidenBotSessionState.NEEDS_MODEL

/**
 * Concurrent multi-host registry: one long-lived [AidenHostConnection] per paired
 * [AidenInstallation] in [AidenInstallationStore], all active simultaneously. Entries only appear
 * and leave through [sync] as the saved installations change, and [hostStates] exposes an ordered
 * snapshot of every paired computer for the Computers, Run on and Inbox surfaces.
 *
 * Mirrors iOS `AidenHostRegistry` and adds Android's foreground pause/resume fan-out for every
 * host's revision 73 `inbox:events` hint stream.
 */
class AidenHostRegistry(
    private val installationStore: AidenInstallationStore,
    private val scope: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.Default),
    private val httpClientProvider: ((AidenInstallation) -> OkHttpClient)? = null,
    private val connectionDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val readSnapshotCache: AidenReadSnapshotCache? = null
) {
    private val registryJob = SupervisorJob(scope.coroutineContext[Job])
    private val registryScope = CoroutineScope(scope.coroutineContext + registryJob)
    private val lock = Any()

    private val _connections = MutableStateFlow<Map<String, AidenHostConnection>>(emptyMap())
    val connections: StateFlow<Map<String, AidenHostConnection>> = _connections.asStateFlow()

    private val _hostStates = MutableStateFlow<List<AidenHostSummaryState>>(emptyList())
    val hostStates: StateFlow<List<AidenHostSummaryState>> = _hostStates.asStateFlow()

    @Volatile
    private var foreground: Boolean = false

    @Volatile
    private var closed: Boolean = false

    private val observerJob: Job

    init {
        sync(installationStore.installations.value)
        observerJob = registryScope.launch {
            installationStore.installations.collect { installations -> sync(installations) }
        }
    }

    val ordered: List<AidenHostConnection>
        get() = sortedConnections(_connections.value)

    fun connection(instanceId: String): AidenHostConnection? = _connections.value[instanceId]

    fun client(instanceId: String): AidenRemoteClient? = connection(instanceId)?.client

    /**
     * Matches the registry's connections to [installations]. A machine still paired with the same
     * pairing keeps its connection; an unpaired or re-paired machine's connection is stopped and
     * removed. New machines get a connection in `.connecting`, ready for [refreshAll].
     */
    fun sync(installations: List<AidenInstallation> = installationStore.installations.value) {
        if (closed) return
        val retired = mutableListOf<AidenHostConnection>()
        synchronized(lock) {
            val current = _connections.value
            val byId = installations.associateBy { it.id }
            val next = LinkedHashMap<String, AidenHostConnection>(current.size)
            for ((id, connection) in current) {
                val installation = byId[id]
                if (installation == null || connection.pairing != installation.pairing) {
                    retired += connection
                } else {
                    next[id] = connection
                }
            }
            for (installation in installations) {
                val existing = next[installation.id]
                if (existing == null) {
                    next[installation.id] = AidenHostConnection(
                        installation = installation,
                        installationStore = installationStore,
                        httpClientProvider = httpClientProvider,
                        connectionDispatcher = connectionDispatcher,
                        initialForeground = foreground,
                        onChange = ::refreshSummaries,
                        readSnapshotCache = readSnapshotCache,
                        pollRoleProvider = { pollRole(installation.id) }
                    )
                } else {
                    existing.adopt(installation)
                }
            }
            if (next != current) {
                _connections.value = next
                refreshSummariesLocked(next)
            }
        }
        retired.forEach { it.close() }
    }

    /** Refreshes every paired computer concurrently and returns a job joining all attempts. */
    fun refreshAll(): Job {
        if (closed) return completedJob()
        sync()
        val jobs = _connections.value.values.map { it.launchRefresh() }
        return registryScope.launch {
            jobs.joinAll()
        }
    }

    /** Refreshes one paired computer; a pairing that is gone completes without work. */
    fun refresh(instanceId: String): Job {
        if (closed) return completedJob()
        sync()
        val connection = connection(instanceId) ?: return completedJob()
        return connection.launchRefresh()
    }

    /**
     * Pauses every host's hint stream and poll loop when the app leaves the foreground;
     * on return, reopens hint streams, restarts foreground polling, and refreshes non-connected hosts.
     * Returns a [Job] that completes when any triggered foreground recovery refreshes finish.
     */
    fun onForegroundChanged(foreground: Boolean): Job {
        if (closed) return completedJob()
        this.foreground = foreground
        val recoveryJobs = _connections.value.values.mapNotNull { it.onForegroundChanged(foreground) }
        if (recoveryJobs.isEmpty()) return completedJob()
        return registryScope.launch {
            recoveryJobs.joinAll()
        }
    }

    /** Retries every paired computer that is not currently connected when network returns. */
    fun onNetworkAvailable(): Job {
        if (closed) return completedJob()
        sync()
        val jobs = _connections.value.values
            .filter { it.shouldRefreshWhenNotConnected() }
            .map { it.onNetworkAvailable() }
        if (jobs.isEmpty()) return completedJob()
        return registryScope.launch {
            jobs.joinAll()
        }
    }

    /** Stops every connection and hint stream, closes clients, and ends the registry's scope. */
    fun close() {
        synchronized(lock) {
            if (closed) return
            closed = true
        }
        observerJob.cancel()
        val connectionsToClose = synchronized(lock) {
            val old = _connections.value.values.toList()
            if (_connections.value.isNotEmpty()) {
                _connections.value = emptyMap()
                _hostStates.value = emptyList()
            }
            old
        }
        connectionsToClose.forEach { it.close() }
        registryJob.cancel()
    }

    private fun refreshSummaries() {
        synchronized(lock) {
            refreshSummariesLocked(_connections.value)
        }
    }

    private fun refreshSummariesLocked(connections: Map<String, AidenHostConnection>) {
        _hostStates.value = sortedConnections(connections).map { it.summary() }
    }

    private fun sortedConnections(connections: Map<String, AidenHostConnection>): List<AidenHostConnection> =
        connections.values.sortedWith(
            compareBy<AidenHostConnection> { it.installation.createdAt }.thenBy { it.instanceId }
        )

    private fun pollRole(instanceId: String): AidenInboxPollRole =
        AidenInboxPollPolicy.role(
            isInboxVisible = true,
            isFocusedMachine = installationStore.activeInstallationId.value == instanceId,
            machineCount = _connections.value.size
        )

    private fun completedJob(): Job = Job().apply { complete() }
}
