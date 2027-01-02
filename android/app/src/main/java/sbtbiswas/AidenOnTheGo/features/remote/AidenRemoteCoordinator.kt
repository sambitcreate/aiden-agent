package sbtbiswas.AidenOnTheGo.features.remote

import androidx.annotation.StringRes
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionStore
import sbtbiswas.AidenOnTheGo.intents.AidenIntentCatalogStore
import sbtbiswas.AidenOnTheGo.intents.AidenIntentInstallationRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentWorkspaceRecord
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.persistence.AidenBotCache
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenVisualDocumentCache
import sbtbiswas.AidenOnTheGo.persistence.AidenChatDraftStore
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenModelPreferenceStore
import sbtbiswas.AidenOnTheGo.persistence.AidenProductNavigationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotCache
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotKeys
import sbtbiswas.AidenOnTheGo.persistence.AidenScheduledTaskCache
import sbtbiswas.AidenOnTheGo.persistence.AidenUsageCache
import sbtbiswas.AidenOnTheGo.persistence.AidenWorkspaceArchiveStore
import sbtbiswas.AidenOnTheGo.persistence.AidenWorkspaceEnvironmentCache
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import kotlinx.serialization.builtins.ListSerializer
import okhttp3.OkHttpClient
import java.io.File
import java.util.UUID

/**
 * Why the active computer can't be reached. [pairAgain] offers the pairing screen: the pairing is
 * kept, but only a new one can reach this computer again.
 */
data class AidenConnectionIssue(
    val title: String,
    val message: String,
    val canRetry: Boolean,
    val pairAgain: Boolean = false,
    @param:StringRes val titleRes: Int? = null,
    @param:StringRes val messageRes: Int? = null
) {
    companion object {
        private val pairingRequired = AidenConnectionIssue(
            "Pairing required",
            "Open Connections on the computer and pair this device again.",
            canRetry = false,
            pairAgain = true,
            titleRes = R.string.connection_issue_pairing_required_title,
            messageRes = R.string.connection_issue_pairing_required_message
        )

        fun classify(error: Throwable): AidenConnectionIssue = when {
            error is javax.net.ssl.SSLException || error === AidenRemoteClientException.MissingTrustConfiguration ->
                AidenConnectionIssue(
                    "Verify this computer",
                    "The computer's secure identity could not be verified. Check it on the desktop and pair again if its identity changed.",
                    false,
                    titleRes = R.string.connection_issue_verify_title,
                    messageRes = R.string.connection_issue_verify_message
                )
            error === AidenRemoteClientException.MissingCredential -> pairingRequired
            // The computer no longer knows this device (its records were reset or pruned). Retrying
            // can't help, and only a decoded answer says so: an unreadable 401 stays retryable.
            error is AidenRemoteClientException.Server && error.statusCode == 401 && error.isDecodedEnvelope &&
                error.body.code == sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode.AUTHENTICATION_REQUIRED -> pairingRequired
            else -> classifyTransport(error)
        }

        private fun classifyTransport(error: Throwable): AidenConnectionIssue = when (error) {
            is sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException ->
                AidenConnectionIssue(
                    "Update required",
                    "The computer returned data this app cannot use. Update Aiden on both devices, then retry.",
                    true,
                    titleRes = R.string.connection_issue_update_title,
                    messageRes = R.string.connection_issue_update_message
                )
            is java.net.SocketTimeoutException ->
                AidenConnectionIssue(
                    "Computer did not answer",
                    "Check that Aiden is running on the computer and try again.",
                    true,
                    titleRes = R.string.connection_issue_timeout_title,
                    messageRes = R.string.connection_issue_timeout_message
                )
            is java.net.UnknownHostException, is java.net.NoRouteToHostException ->
                AidenConnectionIssue(
                    "Check the network",
                    "Check Wi-Fi or cellular data and Tailscale if you use it. Saved conversations remain available.",
                    true,
                    titleRes = R.string.connection_issue_network_title,
                    messageRes = R.string.connection_issue_network_message
                )
            else -> AidenConnectionIssue(
                "Computer unavailable",
                "Check that Aiden is running and both devices can reach the same network or Tailscale, then retry.",
                true,
                titleRes = R.string.connection_issue_unavailable_title,
                messageRes = R.string.connection_issue_unavailable_message
            )
        }
    }
}
/**
 * The opt-in grants this phone asks a Mac for, each only from a Mac that announces its
 * feature, in this order. Older Macs never announce the newer features, so they never see the
 * phone-scoped subsets requested.
 */
private val AIDEN_PROGRESS_GRANTS: List<Pair<(AidenServer) -> Boolean, List<AidenRemoteCapability>>> = listOf(
    // Contract revision 32: native conversation app control panels.
    AidenServer::supportsChatUiPanels to listOf(AidenRemoteCapability.APP_CONTROLS_READ, AidenRemoteCapability.APP_CONTROLS_RESPOND),
    AidenServer::supportsChatTasks to listOf(AidenRemoteCapability.TASKS_READ),
    AidenServer::supportsChatAgents to listOf(AidenRemoteCapability.AGENTS_READ),
    AidenServer::supportsQuestionPrompts to listOf(AidenRemoteCapability.QUESTIONS_RESPOND),
    AidenServer::supportsChatSkills to listOf(AidenRemoteCapability.SKILLS_INVOKE),
    // Contract revision 24: the phone-scoped run subset.
    AidenServer::supportsPhoneRunControl to AidenRemoteCapability.PHONE_RUNS,
    // Contract revision 26: the phone simulator grant.
    AidenServer::supportsMobileSimulators to AidenRemoteCapability.PHONE_SIMULATORS,
    // Contract revision 27: memory and routine proposal cards.
    AidenServer::offersBotCards to AidenRemoteCapability.PHONE_BOT_CARDS,
    // Contract revision 30: activity frames and Chat activity.
    AidenServer::offersBotActivity to AidenRemoteCapability.PHONE_BOT_ACTIVITY
)

/**
 * What to ask [server] for: each grant whose feature the Mac announces and that [installation]
 * doesn't already hold. A grant left over from an older pairing is never asked for, or trusted,
 * without its feature.
 */
internal fun aidenProgressCapabilitiesToRequest(
    server: AidenServer,
    installation: AidenInstallation
): List<AidenRemoteCapability> =
    AIDEN_PROGRESS_GRANTS
        .filter { (announced, _) -> announced(server) }
        .flatMap { (_, grants) -> grants }
        .filterNot { installation.hasNegotiatedAccess(it) }
        .distinct()

private val AIDEN_FEATURE_GATED_PROGRESS_CAPABILITIES: Set<AidenRemoteCapability> =
    AIDEN_PROGRESS_GRANTS.flatMap { (_, grants) -> grants }.toSet()

/**
 * Revision 37: a Mac that offers `bot:handoffs` in `serverCapabilities` is asked for it in the
 * batched negotiation unless [installation] already holds it. Revision 40: `bot:handoff-notes`
 * joins hand-offs only when the Mac offers it too, so a Mac on an earlier revision still grants
 * hand-offs, and a phone that holds them asks for the notes alone once its Mac updates.
 * Revision 43's `bot:handoff-on-mac` joins the same way. The group stays together during
 * per-group fallback.
 */
internal fun aidenBotHandoffGrantsToRequest(server: AidenServer, installation: AidenInstallation): List<AidenRemoteCapability> {
    if (!server.offersBotHandoffs) return emptyList()
    val offered = listOfNotNull(
        AidenRemoteCapability.BOT_HANDOFFS,
        AidenRemoteCapability.BOT_HANDOFF_NOTES.takeIf { server.offersBotHandoffNotes },
        AidenRemoteCapability.BOT_HANDOFF_ON_MAC.takeIf { server.offersBotHandoffOnMac }
    )
    return offered.filterNot { server.capabilities.contains(it) || installation.hasNegotiatedAccess(it) }
}

/**
 * Opt-in groups offered after the feature-gated progress grants, in the order
 * the old sequential negotiation used so per-group fallback keeps that order.
 * Hand-offs are added first by their own group; BOT_UX capabilities stay one
 * group each so a refusal of one name cannot take another down with it.
 */
private val AIDEN_NEGOTIABLE_OPT_IN_GROUPS: List<List<AidenRemoteCapability>> = listOf(
    AidenRemoteCapability.PHONE_SCHEDULE_CARDS,
    AidenRemoteCapability.PHONE_BOT_IMAGES,
    AidenRemoteCapability.PHONE_BOT_ISSUES,
    listOf(AidenRemoteCapability.BOT_ACCESS_REQUESTS),
    listOf(AidenRemoteCapability.BOT_PLANS),
    AidenRemoteCapability.PHONE_CHAT_JOBS,
    AidenRemoteCapability.PHONE_ATTACHMENTS_RAW,
    AidenRemoteCapability.PHONE_CHAT_NEW_WORKTREE,
    AidenRemoteCapability.PHONE_CHAT_CONTINUE_IN_NEW_CHAT,
    AidenRemoteCapability.PHONE_STREAM_SNAPSHOT_REASONS,
    AidenRemoteCapability.PHONE_BOT_NEEDS_YOU,
    listOf(AidenRemoteCapability.BOT_WATCHES),
    listOf(AidenRemoteCapability.BOT_OPEN_WORK),
    listOf(AidenRemoteCapability.BOT_ROUTINE_MODELS),
    listOf(AidenRemoteCapability.BOT_PEERS),
    AidenRemoteCapability.PHONE_BOT_MESSAGING,
    listOf(AidenRemoteCapability.BOT_ALLOWED)
) + AidenRemoteCapability.BOT_UX.map { listOf(it) } + listOf(
    AidenRemoteCapability.PHONE_APPROVAL_PLAIN_WORDS,
    listOf(AidenRemoteCapability.BOT_LAST_ACTIVE),
    listOf(AidenRemoteCapability.BOT_MEMORY_TEXT),
    listOf(AidenRemoteCapability.LIVE_VOICE),
    AidenRemoteCapability.PHONE_AGENTS_WORKTREES,
    AidenRemoteCapability.PHONE_AGENTS_BACKGROUND_V1,
    AidenRemoteCapability.PHONE_AGENTS_CONTROL_V1,
    AidenRemoteCapability.PHONE_AGENTS_QUESTIONS_V1,
    AidenRemoteCapability.PHONE_AGENTS_ACCEPTANCE_V1,
    AidenRemoteCapability.PHONE_AGENTS_CUSTOM_V1,
    AidenRemoteCapability.PHONE_AGENTS_USAGE_V1,
    AidenRemoteCapability.PHONE_AGENTS_WATCHDOG_V1,
    AidenRemoteCapability.PHONE_AGENTS_WORKFLOWS_V1,
    listOf(AidenRemoteCapability.CHAT_AGENT_SLIDER),
    listOf(AidenRemoteCapability.INBOX_EVENTS),
    listOf(AidenRemoteCapability.RUNS_PROMPT_SNAPSHOT),
    AidenRemoteCapability.PHONE_APP_PROPOSALS
)

/**
 * Returns the ordered capability groups to request in a batched
 * `POST /device/capabilities` call: feature-gated progress grants from
 * [aidenProgressCapabilitiesToRequest] combined with missing advertised opt-in
 * grants from [AidenRemoteCapability.REQUESTABLE]. Android's platform
 * exclusion (`push:alerts`) is accepted in the canonical vocabulary but never
 * requested here.
 */
internal fun aidenNegotiableCapabilityGroupsToRequest(
    server: AidenServer,
    installation: AidenInstallation
): List<List<AidenRemoteCapability>> {
    val groups = mutableListOf<List<AidenRemoteCapability>>()
    val seen = mutableSetOf<AidenRemoteCapability>()

    val progress = aidenProgressCapabilitiesToRequest(server, installation)
    if (progress.isNotEmpty()) {
        groups.add(progress)
        seen.addAll(progress)
    }

    val advertised = server.serverCapabilities?.toSet() ?: return groups
    val requestable = AidenRemoteCapability.REQUESTABLE.toSet()

    val handoffs = aidenBotHandoffGrantsToRequest(server, installation)
        .filter { it in requestable && seen.add(it) }
    if (handoffs.isNotEmpty()) {
        groups.add(handoffs)
    }

    val handoffSet = AidenRemoteCapability.PHONE_BOT_HANDOFFS.toSet()
    for (group in AIDEN_NEGOTIABLE_OPT_IN_GROUPS) {
        val requested = group.filter { capability ->
            capability !in handoffSet &&
                capability !in AIDEN_FEATURE_GATED_PROGRESS_CAPABILITIES &&
                capability in requestable &&
                capability in advertised &&
                !installation.hasNegotiatedAccess(capability) &&
                seen.add(capability)
        }
        if (requested.isNotEmpty()) {
            groups.add(requested)
        }
    }

    return groups
}

private sealed interface BatchNegotiationOutcome {
    data class Succeeded(val server: AidenServer) : BatchNegotiationOutcome
    data object RejectedFallbackEligible : BatchNegotiationOutcome
    data object Skipped : BatchNegotiationOutcome
}

/**
 * Negotiates all missing advertised progress and opt-in capabilities in a
 * single batched `POST /device/capabilities` + `GET /server` round-trip
 * (splitting only if the JSON payload would exceed 960 UTF-8 bytes). Runs
 * at most one follow-up pass if turning on `acceptsProgressCapabilities`
 * unlocks `agents:*` grants in `refreshed.serverCapabilities`. Falls back to
 * per-group negotiation when a batch is refused or hits an unexpected server
 * or transport error, so one failed request never drops the other groups.
 */
internal suspend fun aidenNegotiateCapabilities(
    installationStore: AidenInstallationStore,
    client: AidenRemoteClient,
    initialServer: AidenServer,
    installationId: String,
    instanceId: String,
    isCurrent: () -> Boolean,
    expectedPairing: AidenPairingIdentity? = null
): AidenServer {
    var currentServer = initialServer
    val attempted = mutableSetOf<AidenRemoteCapability>()
    repeat(2) { passIndex ->
        if (!isCurrent()) return currentServer
        val currentInstallation = installationStore.installations.value.firstOrNull { it.id == installationId }
            ?: return currentServer
        val groups = aidenNegotiableCapabilityGroupsToRequest(currentServer, currentInstallation)
            .map { group -> group.filterNot { it in attempted } }
            .filter { it.isNotEmpty() }
        if (groups.isEmpty()) return currentServer

        val batched = groups.flatten().distinct()
        attempted.addAll(batched)
        val chunks = AidenRemoteCapability.chunkForDeviceCapabilitiesRequest(batched)
        var progressed = false
        for (chunk in chunks) {
            if (!isCurrent()) return currentServer
            val chunkSet = chunk.toSet()
            val chunkGroups = groups
                .map { group -> group.filter { it in chunkSet } }
                .filter { it.isNotEmpty() }
            val outcome = attemptCapabilityBatch(
                installationStore = installationStore,
                client = client,
                installationId = installationId,
                instanceId = instanceId,
                accepts = chunk,
                isCurrent = isCurrent,
                expectedPairing = expectedPairing
            )
            when (outcome) {
                is BatchNegotiationOutcome.Succeeded -> {
                    currentServer = outcome.server
                    progressed = true
                }
                BatchNegotiationOutcome.RejectedFallbackEligible -> {
                    if (chunkGroups.size <= 1) continue
                    for (group in chunkGroups) {
                        if (!isCurrent()) return currentServer
                        val fallback = attemptCapabilityBatch(
                            installationStore = installationStore,
                            client = client,
                            installationId = installationId,
                            instanceId = instanceId,
                            accepts = group,
                            isCurrent = isCurrent,
                            expectedPairing = expectedPairing
                        )
                        if (fallback is BatchNegotiationOutcome.Succeeded) {
                            currentServer = fallback.server
                            progressed = true
                        }
                    }
                }
                BatchNegotiationOutcome.Skipped -> Unit
            }
        }
        if (!progressed || passIndex > 0) return currentServer
    }
    return currentServer
}

private suspend fun attemptCapabilityBatch(
    installationStore: AidenInstallationStore,
    client: AidenRemoteClient,
    installationId: String,
    instanceId: String,
    accepts: List<AidenRemoteCapability>,
    isCurrent: () -> Boolean,
    expectedPairing: AidenPairingIdentity? = null
): BatchNegotiationOutcome {
    if (accepts.isEmpty() || !isCurrent()) {
        return BatchNegotiationOutcome.Skipped
    }
    return try {
        val completeCapabilities = client.updateDeviceCapabilities(accepts)
        if (!isCurrent()) return BatchNegotiationOutcome.Skipped
        val refreshed = client.server()
        if (!isCurrent()) return BatchNegotiationOutcome.Skipped
        if (refreshed.instanceId != instanceId) {
            throw AidenRemoteContractException.InvalidPairingExchange
        }
        val refreshedServerCapabilities = refreshed.serverCapabilities
        if (refreshedServerCapabilities == null || !refreshedServerCapabilities.containsAll(completeCapabilities)) {
            // /server did not confirm every requested grant; fail closed without
            // persisting an unconfirmed grant or support projection.
            return BatchNegotiationOutcome.Skipped
        }
        val updated = installationStore.updateNegotiatedCapabilities(
            instanceId = instanceId,
            serverCapabilities = refreshedServerCapabilities,
            serverName = refreshed.name,
            deviceCapabilities = refreshed.capabilities,
            negotiatedCapabilities = completeCapabilities,
            serverFeatures = refreshed.features,
            expectedPairing = expectedPairing
        )
        if (!updated) return BatchNegotiationOutcome.Skipped
        BatchNegotiationOutcome.Succeeded(refreshed)
    } catch (error: CancellationException) {
        throw error
    } catch (error: AidenRemoteContractException.InvalidPairingExchange) {
        throw error
    } catch (error: AidenRemoteClientException.Server) {
        if (error.statusCode == 401 ||
            error.isCredentialRevoked ||
            error.body.code == sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode.CREDENTIAL_REVOKED
        ) {
            throw error
        }
        BatchNegotiationOutcome.RejectedFallbackEligible
    } catch (_: java.io.IOException) {
        BatchNegotiationOutcome.RejectedFallbackEligible
    } catch (_: Exception) {
        BatchNegotiationOutcome.Skipped
    }
}

/**
 * One pairing: the Mac, this phone's device id there, and when it was made. Unpairing and
 * pairing the same Mac again is another pairing, so nothing started for the old one lands in
 * the new one.
 */
data class AidenPairingIdentity(val instanceId: String, val deviceId: String, val pairedAt: java.time.Instant)

val AidenInstallation.pairing: AidenPairingIdentity
    get() = AidenPairingIdentity(instanceId, deviceId, createdAt)

enum class AidenConnectionState {
    NEEDS_PAIRING,
    CONNECTING,
    CONNECTED,
    OFFLINE
}

class AidenRemoteCoordinator(
    val installationStore: AidenInstallationStore,
    storageDir: File,
    private val chatCache: AidenChatCache = AidenChatCache(storageDir),
    private val draftStore: AidenChatDraftStore = AidenChatDraftStore(storageDir),
    private val navigationStore: AidenProductNavigationStore = AidenProductNavigationStore(storageDir),
    private val intentCatalogStore: AidenIntentCatalogStore? = null,
    private val scope: CoroutineScope = CoroutineScope(Dispatchers.Main + Job()),
    /** Where unsent Bot messages wait on disk; the app passes `noBackupFilesDir` so they never reach a backup. */
    botOutboxDir: File = storageDir,
    /** Runs the Bot outbox's disk work in order; null uses its own thread. Tests hold it to order a read against a switch. */
    botOutboxIo: java.util.concurrent.Executor? = null,
    /** Saved visual viewer documents; the app passes a directory under `cacheDir`. */
    visualDocumentDir: File = File(storageDir, "visual_documents"),
    /** Where a browser recording waits while it plays (revision 46); the app passes a directory under `cacheDir`. */
    val browserRecordingDir: File = File(storageDir, "browser_recordings"),
    private val httpClientProvider: ((AidenInstallation) -> OkHttpClient)? = null
) {
    /** Visual viewer documents (revision 35), purged whenever a pairing is removed or revoked. */
    val visualDocumentCache = AidenVisualDocumentCache(visualDocumentDir)
    val archiveStore = AidenWorkspaceArchiveStore(storageDir)
    val workspaceCache = AidenWorkspaceEnvironmentCache(File(storageDir, "workspace_cache"))
    val scheduledCache = AidenScheduledTaskCache(File(storageDir, "scheduled_tasks_cache"))
    val usageCache = AidenUsageCache(File(storageDir, "usage_cache"))
    val botCache = AidenBotCache(storageDir)
    val botWatchJournals = sbtbiswas.AidenOnTheGo.persistence.AidenBotWatchJournalStore(installationStore.secureStore)
    val botPeerJournals = sbtbiswas.AidenOnTheGo.persistence.AidenBotWatchJournalStore(installationStore.secureStore, "bot-peers", 1088)
    val botRoutineControlJournals = sbtbiswas.AidenOnTheGo.persistence.AidenBotWatchJournalStore(installationStore.secureStore, "bot-routine-controls", 1088)
    val botOpenWorkJournals = sbtbiswas.AidenOnTheGo.persistence.AidenBotWatchJournalStore(installationStore.secureStore, "bot-open-work")
    /** Bot chats' last transcripts and unsent messages (R14, R17), purged with the pairing. */
    val botSessionStore = File(botOutboxDir, "BotOutbox-v1").let { dir ->
        botOutboxIo?.let { AidenBotSessionStore(dir, io = it) } ?: AidenBotSessionStore(dir)
    }
    val modelPreferenceStore = AidenModelPreferenceStore(storageDir)
    val readSnapshotCache = AidenReadSnapshotCache(File(storageDir, "read_snapshots"))
    private val workspaceListSerializer = ListSerializer(AidenWorkspace.serializer())

    private val _connectionState = MutableStateFlow(
        if (installationStore.activeInstallation == null) {
            AidenConnectionState.NEEDS_PAIRING
        } else {
            AidenConnectionState.CONNECTING
        }
    )
    val connectionState: StateFlow<AidenConnectionState> = _connectionState.asStateFlow()
    private val _connectionIssue = MutableStateFlow<AidenConnectionIssue?>(null)
    val connectionIssue: StateFlow<AidenConnectionIssue?> = _connectionIssue.asStateFlow()

    private val _serverInfo = MutableStateFlow<AidenServer?>(null)
    val serverInfo: StateFlow<AidenServer?> = _serverInfo.asStateFlow()

    private val _client = MutableStateFlow<AidenRemoteClient?>(null)
    val client: StateFlow<AidenRemoteClient?> = _client.asStateFlow()

    /**
     * The Mac's feature tokens: this connection's `/server` answer, else those the active pairing
     * saved from its last answer, else null for a pairing that never heard `/server`. Gates read
     * these so a connecting or cold open behaves like the last connected one instead of falling
     * to a legacy path.
     */
    fun knownServerFeatures(server: AidenServer? = _serverInfo.value): List<String>? =
        server?.features ?: installationStore.activeInstallation?.serverFeatures

    /** Revision 25: Bots open their durable session, read from [knownServerFeatures]. */
    fun supportsBotDurableSession(server: AidenServer? = _serverInfo.value): Boolean =
        knownServerFeatures(server)?.contains(AidenRemoteProtocol.BOT_DURABLE_SESSION_FEATURE) == true
    /** The client [refreshClient] last made, with the pairing it was made for. */
    @Volatile
    private var clientOwner: Pair<AidenPairingIdentity, AidenRemoteClient>? = null
    private val clientStateLock = Any()

    /** A live host connection whose client and state were adopted synchronously on a switch. */
    @Volatile
    private var adoptedHostConnection: AidenHostConnection? = null

    private val _workspaces = MutableStateFlow<List<AidenWorkspace>>(emptyList())
    val workspaces: StateFlow<List<AidenWorkspace>> = _workspaces.asStateFlow()

    private val _hasCompletedWorkspaceRefresh = MutableStateFlow(false)
    val hasCompletedWorkspaceRefresh: StateFlow<Boolean> = _hasCompletedWorkspaceRefresh.asStateFlow()

    private val _isMutating = MutableStateFlow(false)
    val isMutating: StateFlow<Boolean> = _isMutating.asStateFlow()

    private val _errorMessage = MutableStateFlow<String?>(null)
    val errorMessage: StateFlow<String?> = _errorMessage.asStateFlow()
    private var activationGeneration: Long = 0
    private var pinnedHttp: Pair<PinnedHttpKey, OkHttpClient>? = null

    private data class PinnedHttpKey(val serverSpkiSha256: String, val trust: AidenPairingTrust?, val endpoint: String)

    /**
     * One OkHttp client per pinned trust anchor. Retrying or re-activating the
     * same installation reuses its connection pool, dispatcher threads, and TLS
     * sessions instead of building a fresh client each time.
     */
    private fun pinnedHttpClient(installation: AidenInstallation): OkHttpClient {
        val key = PinnedHttpKey(installation.serverSpkiSha256, installation.pairingTrust, installation.endpoint)
        pinnedHttp?.let { (cachedKey, cached) -> if (cachedKey == key) return cached }
        return AidenRemoteClient.createOkHttpClient(key.serverSpkiSha256, key.trust, key.endpoint)
            .also { pinnedHttp = key to it }
    }

    val activeInstanceId: String?
        get() = installationStore.activeInstallation?.instanceId

    /** The pairing in use now, or null with none. */
    val activePairing: AidenPairingIdentity?
        get() = installationStore.activeInstallation?.pairing

    /** True while [pairing] is still the pairing in use. */
    fun holdsPairing(pairing: AidenPairingIdentity?): Boolean = pairing != null && activePairing == pairing

    /**
     * The client while it was made for [pairing] and [pairing] is still in use, or null. Right
     * after a switch the pairing in use changes before its client does; this never hands one
     * pairing's work the other pairing's client.
     */
    fun pairedClient(pairing: AidenPairingIdentity?): AidenRemoteClient? {
        val (owner, made) = clientOwner ?: return null
        return made.takeIf { owner == pairing && holdsPairing(pairing) && _client.value === made }
    }

    /**
     * Writes a Bot detail to the cache only while the pairing that was active when this was
     * made still is, so a save that finishes after an unpair or a re-pair never lands in
     * another pairing's cache.
     */
    fun pinnedBotCache(): (AidenBotDetail) -> Unit {
        val pairing = activePairing
        return { detail -> if (holdsPairing(pairing)) botCache.putBotDetail(detail) }
    }

    /**
     * Shows a Bot detail the Mac hasn't confirmed (an edit on its way, or a rollback) on every
     * screen without writing it to disk, pinned to the pairing like [pinnedBotCache].
     */
    fun pinnedBotShow(): (AidenBotDetail) -> Unit {
        val pairing = activePairing
        return { detail -> if (holdsPairing(pairing)) botCache.showBotDetail(detail) }
    }

    /**
     * Runs [block] on the coordinator's own scope, which outlives every screen. For work a
     * person started and may leave behind: a settings pick still saving after they back out.
     */
    fun launchDetached(block: suspend () -> Unit): Job {
        val entry = DetachedWork(activePairing)
        val job = scope.launch { block() }
        entry.job = job
        detachedWork += entry
        job.invokeOnCompletion { detachedWork.remove(entry) }
        return job
    }

    private class DetachedWork(val pairing: AidenPairingIdentity?) {
        lateinit var job: Job
    }

    private val detachedWork = java.util.concurrent.CopyOnWriteArrayList<DetachedWork>()

    /** Work started for one pairing doesn't run on for another, or for none. */
    private fun cancelDetachedWork(keep: (AidenPairingIdentity?) -> Boolean) {
        detachedWork.filterNot { keep(it.pairing) }.forEach { it.job.cancel() }
    }

    private val pairingMemos = mutableMapOf<Pair<AidenPairingIdentity?, String>, Any>()

    /** One [create]d object per pairing and [key], for state that must be shared across screens. */
    @Suppress("UNCHECKED_CAST")
    fun <T : Any> pairingMemo(key: String, create: () -> T): T =
        pairingMemos.getOrPut(activePairing to key) { create() } as T

    /**
     * Pairing-scoped Keep Awake controller backed by the coordinator's scope so navigating Back
     * or a transient disconnect never cancels an in-flight save, while unpair/re-pair isolates it.
     */
    fun keepAwakeController(): sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeController {
        val pairing = activePairing
        return pairingMemo("keep-awake") {
            sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeController(
                snapshotCache = readSnapshotCache,
                saveScope = scope,
                canPersist = { holdsPairing(pairing) }
            )
        }
    }

    /** Pairing-scoped Keep Awake controller for any paired machine (active or secondary). */
    fun keepAwakeController(pairing: AidenPairingIdentity): sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeController {
        @Suppress("UNCHECKED_CAST")
        return pairingMemos.getOrPut(pairing to "keep-awake") {
            sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeController(
                snapshotCache = readSnapshotCache,
                saveScope = scope,
                canPersist = { installationStore.installations.value.any { it.pairing == pairing } }
            )
        } as sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeController
    }

    /** Both delete entry points keep cleanup bound to the pairing that accepted the deletion. */
    suspend fun deleteBot(client: AidenRemoteClient, botId: String, deleter: sbtbiswas.AidenOnTheGo.features.bots.AidenBotDeleter) {
        val pairing = activePairing ?: throw AidenRemoteClientException.InstallationChanged
        if (pairedClient(pairing) !== client) throw AidenRemoteClientException.InstallationChanged
        deleteBot(pairing, client, botId, deleter)
    }

    /** Deletes a Bot through a host-scoped client and purges that pairing's Bot state. */
    suspend fun deleteBot(
        pairing: AidenPairingIdentity,
        client: AidenRemoteClient,
        botId: String,
        deleter: sbtbiswas.AidenOnTheGo.features.bots.AidenBotDeleter
    ) {
        deleter.delete(client, botId)
        botPeerJournals.purgeBot(pairing.instanceId, pairing.deviceId, pairing.pairedAt, botId)
        botRoutineControlJournals.purgeBot(pairing.instanceId, pairing.deviceId, pairing.pairedAt, botId)
        pairingMemos.entries.removeAll { entry ->
            entry.key.first == pairing && (
                (entry.value as? sbtbiswas.AidenOnTheGo.features.bots.AidenBotRoutineModelsController)?.botId == botId ||
                    (entry.value as? sbtbiswas.AidenOnTheGo.features.bots.AidenBotPeersController)?.botId == botId
                )
        }
    }

    /**
     * Whether the active pairing's Mac last announced `bot-activity-v1` and this phone holds
     * `bot:activity` (R21: the feature and the grant, both persisted). It stands in until
     * `/server` answers, so an offline open keeps the line, Steer and Queue, and Chat activity.
     */
    val cachedBotActivitySupported: Boolean
        get() = installationStore.activeInstallation?.cachedBotActivitySupported == true

    /**
     * True while [client] is still the active client of installation [instanceId]. A read
     * started before a pairing was removed, revoked, or switched must check this right before
     * it publishes or caches its response, so it can never recreate a purged cache.
     */
    fun holdsReadAuthority(client: AidenRemoteClient?, instanceId: String?): Boolean {
        val pairing = activePairing ?: return false
        return client != null &&
            instanceId != null &&
            pairing.instanceId == instanceId &&
            pairedClient(pairing) === client
    }

    /** Stores [value] in the read-snapshot cache only if the request still holds read authority. */
    fun <T> storeReadSnapshotIfCurrent(
        client: AidenRemoteClient?,
        instanceId: String?,
        key: String,
        value: T,
        serializer: kotlinx.serialization.KSerializer<T>
    ): Boolean {
        if (!holdsReadAuthority(client, instanceId)) return false
        readSnapshotCache.store(instanceId!!, key, value, serializer)
        return true
    }

    fun presentError(message: String) {
        _errorMessage.value = message
    }

    fun clearError() {
        _errorMessage.value = null
    }

    init {
        // No download or player belongs to this coordinator yet. Reclaim
        // leftovers from a prior process before admitting any current Play.
        purgeBrowserRecordings()
        scope.launch {
            installationStore.activeInstallationId.collect {
                refreshClient()
                refreshIntentCatalog()
            }
        }
    }

    /**
     * Switches the active machine and immediately moves the coordinator's client, cache scope,
     * server, workspaces and connection state to it. When a live [AidenHostConnection] is handed
     * in for that pairing, its client and current state are adopted synchronously so a pushed
     * detail screen never renders or sends against the previous host.
     */
    fun switchActiveInstallation(instanceId: String, adoptedConnection: AidenHostConnection? = null) {
        val target = installationStore.installations.value.firstOrNull { it.id == instanceId } ?: return
        val wasActive = installationStore.activeInstallationId.value == instanceId
        val connection = adoptedConnection?.takeIf {
            it.pairing == target.pairing &&
                !it.isClosed &&
                it.connectionState.value == AidenConnectionState.CONNECTED &&
                it.client != null
        }
        var needsRefresh = false
        var needsWorkspaceRefresh = false
        var workspaceRefreshGeneration = 0L
        synchronized(clientStateLock) {
            cancelDetachedWork { it != null && it == target.pairing }
            botCache.activate(target.instanceId, target.deviceId)
            val adoptedClient = connection?.client
            if (connection != null && adoptedClient != null) {
                activationGeneration += 1
                clientOwner = target.pairing to adoptedClient
                adoptedHostConnection = connection
                _client.value = adoptedClient
                _serverInfo.value = connection.serverInfo.value
                val adoptedWorkspaces = connection.workspaces.value
                val workspacesLoaded = connection.hasLoadedWorkspaces.value
                if (adoptedWorkspaces.isNotEmpty() || workspacesLoaded) {
                    _workspaces.value = adoptedWorkspaces
                    _hasCompletedWorkspaceRefresh.value = connection.serverInfo.value != null
                } else {
                    _workspaces.value = cachedWorkspaces(target.instanceId)
                    _hasCompletedWorkspaceRefresh.value = false
                    needsWorkspaceRefresh = true
                    workspaceRefreshGeneration = activationGeneration
                }
                _connectionIssue.value = connection.connectionIssue.value
                _connectionState.value = connection.connectionState.value
            } else if (wasActive && clientOwner?.first == target.pairing && _client.value != null) {
                // Already active with a live or in-flight client for the exact same pairing;
                // keep it intact so switching to the active host without a connected registry
                // client never wipes usable state or wedges in CONNECTING.
            } else {
                activationGeneration += 1
                val credential = installationStore.getCredential(target)
                clientOwner = null
                adoptedHostConnection = null
                _client.value = null
                _serverInfo.value = null
                _workspaces.value = emptyList()
                _hasCompletedWorkspaceRefresh.value = false
                _connectionIssue.value = null
                _connectionState.value = if (credential == null) {
                    AidenConnectionState.NEEDS_PAIRING
                } else {
                    AidenConnectionState.CONNECTING
                }
                needsRefresh = wasActive && credential != null
            }
        }
        installationStore.setActiveInstallation(instanceId)
        if (needsRefresh) {
            refreshClient()
        } else if (needsWorkspaceRefresh) {
            refreshWorkspaces(workspaceRefreshGeneration)
        }
        refreshIntentCatalog()
    }

    fun refreshClient() {
        synchronized(clientStateLock) {
            val installation = installationStore.activeInstallation
            cancelDetachedWork { it != null && it == installation?.pairing }
            if (installation == null) {
                activationGeneration += 1
                adoptedHostConnection = null
                clientOwner = null
                _client.value = null
                _serverInfo.value = null
                _workspaces.value = emptyList()
                _hasCompletedWorkspaceRefresh.value = false
                _connectionState.value = AidenConnectionState.NEEDS_PAIRING
                return
            }

            val credential = installationStore.getCredential(installation)
            if (credential == null) {
                activationGeneration += 1
                adoptedHostConnection = null
                clientOwner = null
                _client.value = null
                _serverInfo.value = null
                _workspaces.value = emptyList()
                _hasCompletedWorkspaceRefresh.value = false
                _connectionState.value = AidenConnectionState.NEEDS_PAIRING
                return
            }

            val adopted = adoptedHostConnection
            val currentClient = _client.value
            if (adopted != null &&
                !adopted.isClosed &&
                adopted.pairing == installation.pairing &&
                adopted.connectionState.value == AidenConnectionState.CONNECTED &&
                adopted.client === currentClient &&
                currentClient != null &&
                currentClient.credential == credential &&
                clientOwner == (installation.pairing to currentClient) &&
                _serverInfo.value != null &&
                _connectionState.value == AidenConnectionState.CONNECTED
            ) {
                botCache.activate(installation.instanceId, installation.deviceId)
                return
            }

            activationGeneration += 1
            val generation = activationGeneration

            adoptedHostConnection = null
            val httpClient = httpClientProvider?.invoke(installation) ?: pinnedHttpClient(installation)
            val newClient = AidenRemoteClient(installation, credential, httpClient)
            botCache.activate(installation.instanceId, installation.deviceId)
            clientOwner = installation.pairing to newClient
            _client.value = newClient
            _serverInfo.value = null
            // The last Workspace list renders at once while the desktop is reached.
            _workspaces.value = cachedWorkspaces(installation.instanceId)
            _hasCompletedWorkspaceRefresh.value = false
            _connectionIssue.value = null
            _connectionState.value = AidenConnectionState.CONNECTING

            val pairing = installation.pairing
            scope.launch {
                try {
                    val prefetchWorkspaces = installation.deviceCapabilities.contains(AidenRemoteCapability.WORKSPACE_READ)
                    val (server, workspacesResult) = coroutineScope {
                        val serverDeferred = async { newClient.server().requireInstance(installation) }
                        val workspacesDeferred: Deferred<Result<List<AidenWorkspace>>>? = if (prefetchWorkspaces) {
                            async {
                                try {
                                    Result.success(newClient.workspaces())
                                } catch (error: CancellationException) {
                                    throw error
                                } catch (error: Exception) {
                                    Result.failure(error)
                                }
                            }
                        } else {
                            null
                        }
                        val resolvedServer = try {
                            serverDeferred.await()
                        } catch (error: Throwable) {
                            workspacesDeferred?.cancel()
                            throw error
                        }
                        val resolvedWorkspaces = workspacesDeferred?.await()
                        resolvedServer to resolvedWorkspaces
                    }
                    if (!isCurrent(generation, installation.id, newClient)) return@launch
                    _connectionState.value = AidenConnectionState.CONNECTED
                    val serverCapabilities = server.serverCapabilities ?: server.capabilities
                    if (!serverCapabilities.contains(AidenRemoteCapability.SCHEDULE_READ)) {
                        scheduledCache.purge(installation.instanceId)
                    }
                    installationStore.updateServerCapabilitiesAsync(
                        instanceId = installation.instanceId,
                        serverCapabilities = serverCapabilities,
                        serverName = server.name,
                        deviceCapabilities = server.capabilities,
                        serverFeatures = server.features,
                        expectedPairing = pairing
                    )
                    if (!isCurrent(generation, installation.id, newClient)) return@launch
                    val negotiatedServer = aidenNegotiateCapabilities(
                        installationStore = installationStore,
                        client = newClient,
                        initialServer = server,
                        installationId = installation.id,
                        instanceId = installation.instanceId,
                        isCurrent = { isCurrent(generation, installation.id, newClient) },
                        expectedPairing = pairing
                    )
                    if (!isCurrent(generation, installation.id, newClient)) return@launch
                    // Persist the negotiated grant before publishing serverInfo;
                    // progress consumers use both values as one capability gate.
                    val finalWorkspacesResult = if (workspacesResult?.isSuccess == true) {
                        workspacesResult
                    } else {
                        // The concurrent prefetch failed (or was skipped); retry once after
                        // negotiation before applying anything, and never apply a stale result.
                        try {
                            Result.success(newClient.workspaces())
                        } catch (error: CancellationException) {
                            throw error
                        } catch (error: Exception) {
                            Result.failure(error)
                        }
                    }
                    if (!isCurrent(generation, installation.id, newClient)) return@launch
                    applyWorkspaceRefreshResult(
                        instanceId = installation.instanceId,
                        result = finalWorkspacesResult
                    )
                    _serverInfo.value = negotiatedServer
                } catch (e: AidenRemoteClientException.Server) {
                    if (!isCurrent(generation, installation.id, newClient)) return@launch
                    if (e.isCredentialRevoked) {
                        removeInstallation(installation.id)
                        _connectionState.value = AidenConnectionState.NEEDS_PAIRING
                    } else {
                        _connectionIssue.value = AidenConnectionIssue.classify(e)
                        _connectionState.value = AidenConnectionState.OFFLINE
                    }
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    if (!isCurrent(generation, installation.id, newClient)) return@launch
                    _connectionIssue.value = AidenConnectionIssue.classify(e)
                    _connectionState.value = AidenConnectionState.OFFLINE
                }
            }
        }
    }

    private fun applyWorkspaceRefreshResult(
        instanceId: String,
        result: Result<List<AidenWorkspace>>
    ) {
        result.onSuccess { list ->
            _workspaces.value = list
            // A hidden No workspace record can't be archived (the Chats group has no
            // Unarchive), so a flag an older build left on one is dropped here.
            archiveStore.prune(instanceId, AidenNoWorkspace.choices(list).map { it.id }.toSet())
            readSnapshotCache.store(instanceId, AidenReadSnapshotKeys.WORKSPACES, list, workspaceListSerializer)
            refreshIntentCatalog()
        }
        _hasCompletedWorkspaceRefresh.value = true
    }

    /** Re-reads the Mac's workspaces; callers that must see the result can join the returned job. */
    fun refreshWorkspaces(expectedGeneration: Long = activationGeneration): Job? {
        val currentClient = _client.value ?: return null
        val instanceId = activeInstanceId
        val installationId = installationStore.activeInstallation?.id ?: return null
        return scope.launch {
            try {
                val list = currentClient.workspaces()
                if (!isCurrent(expectedGeneration, installationId, currentClient)) return@launch
                _workspaces.value = list
                if (instanceId != null) {
                    // A hidden No workspace record can't be archived (the Chats group has no
                    // Unarchive), so a flag an older build left on one is dropped here.
                    archiveStore.prune(instanceId, AidenNoWorkspace.choices(list).map { it.id }.toSet())
                    readSnapshotCache.store(instanceId, AidenReadSnapshotKeys.WORKSPACES, list, workspaceListSerializer)
                }
                refreshIntentCatalog()
            } catch (_: Exception) {
            } finally {
                if (isCurrent(expectedGeneration, installationId, currentClient)) {
                    _hasCompletedWorkspaceRefresh.value = true
                }
            }
        }
    }

    /**
     * Removes one pairing and every installation-scoped local artifact in one place.
     * Both user-initiated removal and server credential revocation must use this path.
     */
    fun removeInstallation(id: String) {
        val installation = installationStore.installations.value.firstOrNull { it.id == id } ?: return
        val wasActive = installation.id == installationStore.activeInstallationId.value
        val knownWorkspaceIds = buildSet {
            if (wasActive) addAll(_workspaces.value.map { it.id })
            addAll(
                intentCatalogStore
                    ?.load()
                    ?.workspaces
                    ?.filter { it.instanceId == installation.instanceId }
                    ?.map { it.id }
                    .orEmpty()
            )
        }
        cancelDetachedWork { it?.instanceId != installation.instanceId }
        pairingMemos.entries.removeAll { entry ->
            val remove = entry.key.first?.instanceId == installation.instanceId
            if (remove) {
                (entry.value as? sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeController)?.close()
            }
            remove
        }
        archiveStore.purge(installation.instanceId)
        workspaceCache.purge(installation.instanceId, knownWorkspaceIds)
        scheduledCache.purge(installation.instanceId)
        usageCache.purge(installation.instanceId)
        readSnapshotCache.purge(installation.instanceId)
        botWatchJournals.purge(installation.instanceId, installation.deviceId, installation.createdAt)
        botPeerJournals.purge(installation.instanceId, installation.deviceId, installation.createdAt)
        botRoutineControlJournals.purge(installation.instanceId, installation.deviceId, installation.createdAt)
        botOpenWorkJournals.purge(installation.instanceId, installation.deviceId, installation.createdAt)
        botCache.purge(installation.instanceId, installation.deviceId)
        botSessionStore.purgeInstance(installation.instanceId)
        chatCache.purge(installation.instanceId)
        draftStore.purge(installation.instanceId)
        modelPreferenceStore.purge(installation.instanceId)
        navigationStore.purge(installation.instanceId)
        visualDocumentCache.purgeAll()
        purgeBrowserRecordings()
        if (adoptedHostConnection?.pairing?.instanceId == installation.instanceId) {
            adoptedHostConnection = null
        }
        installationStore.removeInstallation(id)
        if (!wasActive) refreshIntentCatalog()
    }

    /** Drops every recording saved for playback; none outlives the pairing that served it. */
    fun purgeBrowserRecordings() {
        try {
            browserRecordingDir.listFiles()?.forEach { if (it.isFile) it.delete() }
        } catch (_: Exception) {
        }
    }

    private fun refreshIntentCatalog() {
        val installations = installationStore.installations.value
        val activeInstanceId = installationStore.activeInstallationId.value
        val workspaceRecords = if (activeInstanceId == null) {
            emptyList()
        } else {
            // Shortcuts see chats without a workspace as one Chats entry, as the sidebar does.
            AidenNoWorkspace.grouped(_workspaces.value).map { workspace ->
                AidenIntentWorkspaceRecord(
                    id = workspace.id,
                    instanceId = activeInstanceId,
                    name = workspace.name
                )
            }
        }
        intentCatalogStore?.update(
            installations = installations.map { AidenIntentInstallationRecord(it.id, it.name) },
            activeInstallationId = activeInstanceId,
            workspaces = workspaceRecords,
            forInstanceId = activeInstanceId
        )
    }

    private fun cachedWorkspaces(instanceId: String): List<AidenWorkspace> =
        readSnapshotCache.load(instanceId, AidenReadSnapshotKeys.WORKSPACES, workspaceListSerializer).orEmpty()

    /**
     * A `/server` answer from another desktop instance never stands in for this pairing's, even
     * over the same pin: the connection stops, as on iOS (`AidenHostConnection.load`).
     */
    private fun AidenServer.requireInstance(installation: AidenInstallation): AidenServer {
        if (instanceId != installation.instanceId) throw AidenRemoteContractException.InvalidPairingExchange
        return this
    }

    private fun isCurrent(generation: Long, installationId: String, client: AidenRemoteClient): Boolean {
        val active = installationStore.activeInstallation ?: return false
        return activationGeneration == generation &&
            active.id == installationId &&
            _client.value === client &&
            pairedClient(active.pairing) === client
    }

    suspend fun createWorkspace(create: AidenWorkspaceCreate): AidenWorkspace {
        val currentClient = _client.value ?: throw AidenRemoteClientException.Disconnected()
        _isMutating.value = true
        return try {
            val created = currentClient.createWorkspace(create)
            // Reconcile at once with the server's answer; the refresh follows.
            if (_workspaces.value.none { it.id == created.id }) _workspaces.value = _workspaces.value + created
            refreshWorkspaces()
            created
        } finally {
            _isMutating.value = false
        }
    }

    suspend fun updateWorkspace(
        workspace: AidenWorkspace,
        name: String? = null,
        permission: AidenWorkspacePermission? = null,
        memoryEnabled: Boolean? = null
    ): AidenWorkspace {
        val currentClient = _client.value ?: throw AidenRemoteClientException.Disconnected()
        _isMutating.value = true
        return try {
            val updated = currentClient.updateWorkspace(
                id = workspace.id,
                revision = workspace.revision,
                patch = AidenWorkspacePatch(name = name, permission = permission, memoryEnabled = memoryEnabled)
            )
            _workspaces.value = _workspaces.value.map { if (it.id == updated.id) updated else it }
            refreshWorkspaces()
            updated
        } finally {
            _isMutating.value = false
        }
    }

    suspend fun removeWorkspace(workspace: AidenWorkspace) {
        val currentClient = _client.value ?: throw AidenRemoteClientException.Disconnected()
        _isMutating.value = true
        try {
            currentClient.removeWorkspace(workspace.id, workspace.revision)
            archiveStore.forget(workspace.id, activeInstanceId)
            _workspaces.value = _workspaces.value.filterNot { it.id == workspace.id }
            refreshWorkspaces()
        } finally {
            _isMutating.value = false
        }
    }

    suspend fun removeManagedWorktree(workspace: AidenWorkspace): AidenGitResult {
        val currentClient = _client.value ?: throw AidenRemoteClientException.Disconnected()
        _isMutating.value = true
        return try {
            val res = currentClient.deleteManagedGitWorktree(
                workspaceId = workspace.id,
                revision = workspace.revision,
                idempotencyKey = UUID.randomUUID()
            )
            archiveStore.forget(workspace.id, activeInstanceId)
            _workspaces.value = _workspaces.value.filterNot { it.id == workspace.id }
            refreshWorkspaces()
            res
        } finally {
            _isMutating.value = false
        }
    }

    suspend fun pairWithQRCode(payload: AidenPairingPayload, deviceName: String = "Android Device"): AidenInstallation {
        val exchange = AidenRemoteClient.pair(
            payload = payload,
            deviceName = deviceName,
            deviceType = AidenDeviceType.ANDROID_PHONE,
            acceptsProgressCapabilities = true
        )
        val installation = installationStore.addInstallation(exchange, payload.trust)
        refreshClient()
        return installation
    }

    suspend fun pairWithManualCode(code: String, endpoint: String, deviceName: String = "Android Device"): AidenInstallation {
        val result = AidenRemoteClient.pair(
            manualCode = code,
            endpoint = endpoint,
            deviceName = deviceName,
            deviceType = AidenDeviceType.ANDROID_PHONE,
            acceptsProgressCapabilities = true
        )
        val installation = installationStore.addInstallation(result.exchange, result.payload.trust)
        refreshClient()
        return installation
    }
}
