package sbtbiswas.AidenOnTheGo.features.chat

import android.os.SystemClock
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewModelScope
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.flow.firstOrNull
import kotlinx.coroutines.launch
import kotlinx.coroutines.isActive
import kotlinx.coroutines.withContext
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.json.*
import sbtbiswas.AidenOnTheGo.features.remote.AidenAttachmentPreparation
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunEvent
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteEvent
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteStreamEvent
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenChatDraftStore
import sbtbiswas.AidenOnTheGo.persistence.AidenDebouncedDraftWriter
import sbtbiswas.AidenOnTheGo.networking.AidenNetworkAvailability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.networking.AidenStreamNetworkRecovery
import sbtbiswas.AidenOnTheGo.notifications.AidenQuietOpenChat
import sbtbiswas.AidenOnTheGo.notifications.AidenRemoteLiveNotificationManager
import sbtbiswas.AidenOnTheGo.notifications.AgentRunActivityStatus
import sbtbiswas.AidenOnTheGo.notifications.AgentRunBlockingStatus
import sbtbiswas.AidenOnTheGo.notifications.throttleLatest
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteEventType
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import java.time.Instant
import java.util.Base64
import java.util.UUID

/** Cancel on the Setting up worktree row: the message goes back to the composer, unsent. */
private class AidenNewWorktreeCanceled : Exception("Worktree setup canceled.")

/** A staging composer attachment before its remote reference arrives; its phase lives in the states map. */
data class AidenStagingAttachment(val id: String, val name: String, val isImage: Boolean)

/** What the Composable knows about a picked item before preparation starts. */
data class AidenStagingAttachmentDraft(val name: String, val isImage: Boolean)

private class AidenStagingRecord(
    val id: String,
    val name: String,
    val isImage: Boolean,
    val prepare: suspend () -> AidenAttachmentUpload?,
    @Volatile var state: AidenAttachmentUploadState = AidenAttachmentUploadState.Queued,
    @Volatile var upload: AidenAttachmentUpload? = null,
    @Volatile var job: Job? = null,
    @Volatile var cancelled: Boolean = false
)

@OptIn(FlowPreview::class)
class AidenChatViewModel(
    val chatId: String,
    private val coordinator: AidenRemoteCoordinator,
    private val chatCache: AidenChatCache,
    private val draftStore: AidenChatDraftStore,
    val initialChat: AidenChat? = null,
    private val liveNotificationManager: AidenRemoteLiveNotificationManager? = null,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val networkAvailability: AidenNetworkAvailability = AidenNetworkAvailability.AlwaysAvailable,
    private val visualSnapshotRefresh: AidenVisualSnapshotRefreshPolicy = AidenVisualSnapshotRefreshPolicy(),
    private val clock: () -> Instant = Instant::now,
    private val foreignRunAttach: AidenForeignRunAttachPolicy = AidenForeignRunAttachPolicy(),
    private val recoveryClock: () -> Long = SystemClock::elapsedRealtime,
    private val titleRefreshDelay: suspend (Long) -> Unit = { delay(it) }
) : ViewModel() {
    enum class ProgressConnectionState {
        IDLE, CONNECTING, LIVE, LAST_KNOWN, UNAVAILABLE
    }

    private val _chat = MutableStateFlow<AidenChat?>(initialChat ?: chatCache.getChat(chatId))
    val chat: StateFlow<AidenChat?> = _chat.asStateFlow()

    private val _catalog = MutableStateFlow<AidenModelCatalog?>(null)
    val catalog: StateFlow<AidenModelCatalog?> = _catalog.asStateFlow()

    private val _selectedProviderId = MutableStateFlow(_chat.value?.providerId)
    val selectedProviderId: StateFlow<String?> = _selectedProviderId.asStateFlow()

    private val _selectedModelId = MutableStateFlow(_chat.value?.modelId)
    val selectedModelId: StateFlow<String?> = _selectedModelId.asStateFlow()

    private val _selectedThinkingLevel = MutableStateFlow<String?>(null)
    val selectedThinkingLevel: StateFlow<String?> = _selectedThinkingLevel.asStateFlow()

    private val _streamState = MutableStateFlow<AidenStreamState?>(null)
    val streamState: StateFlow<AidenStreamState?> = _streamState.asStateFlow()

    /** True while the active stream is parked offline, waiting for the network to return. */
    private val _isWaitingForNetwork = MutableStateFlow(false)
    val isWaitingForNetwork: StateFlow<Boolean> = _isWaitingForNetwork.asStateFlow()
    private var networkWaitStreamId: String? = null

    private val _liveText = MutableStateFlow("")
    val liveText: StateFlow<String> = _liveText.asStateFlow()

    private val _reasoning = MutableStateFlow("")
    val reasoning: StateFlow<String> = _reasoning.asStateFlow()

    // Reply text passes through the word gate before it is shown, so a word
    // never appears half-typed; reasoning is shown as it arrives.
    private val liveReveal = AidenStreamingRevealGate(viewModelScope) { text ->
        _liveText.value = text
    }

    private val liveTranscript = AidenLiveTranscriptBuffer(viewModelScope) { text, reasoning ->
        liveReveal.submit(text)
        _reasoning.value = reasoning
    }

    private val _tools = MutableStateFlow<List<AidenLiveTool>>(emptyList())
    val tools: StateFlow<List<AidenLiveTool>> = _tools.asStateFlow()

    private val _activityTimeline = MutableStateFlow<AidenGenerationTimeline?>(null)
    val activityTimeline: StateFlow<AidenGenerationTimeline?> = _activityTimeline.asStateFlow()
    private val _imageArrivalRevealGenerationIds = MutableStateFlow<Set<String>>(emptySet())
    /** Generations whose image this phone watched being generated; their settled image reveals once. */
    val imageArrivalRevealGenerationIds: StateFlow<Set<String>> = _imageArrivalRevealGenerationIds.asStateFlow()

    private val _pendingApproval = MutableStateFlow<AidenPendingApproval?>(null)
    val pendingApproval: StateFlow<AidenPendingApproval?> = _pendingApproval.asStateFlow()
    /**
     * Revision 61: the typed card's answered line ("Allowed once"), shown in the card's place at
     * once after a tap. A refusal brings the card back and drops the line; the next approval, the
     * end of the run and the start of another one drop it too.
     */
    private val _answeredApproval = MutableStateFlow<AidenApprovalAnsweredLine?>(null)
    val answeredApproval: StateFlow<AidenApprovalAnsweredLine?> = _answeredApproval.asStateFlow()
    private val _isStopping = MutableStateFlow(false)
    val isStopping: StateFlow<Boolean> = _isStopping.asStateFlow()

    private val _isSubmittingRunInput = MutableStateFlow(false)
    val isSubmittingRunInput: StateFlow<Boolean> = _isSubmittingRunInput.asStateFlow()

    private val _runInputMode = MutableStateFlow(AidenRunInputPresentation.defaultMode)
    /** The busy composer's sticky Queue/Steer mode; back to Queue when the run ends. */
    val runInputMode: StateFlow<AidenStreamInputMode> = _runInputMode.asStateFlow()

    private val _runInputReceipt = MutableStateFlow<String?>(null)
    val runInputReceipt: StateFlow<String?> = _runInputReceipt.asStateFlow()

    private var runInputReceiptToken = 0L
    private var lastRunInputAttempt: AidenRunInputPresentation.Attempt? = null
    private val _isRespondingToApproval = MutableStateFlow(false)
    val isRespondingToApproval: StateFlow<Boolean> = _isRespondingToApproval.asStateFlow()

    private val _pendingQuestion = MutableStateFlow<AidenPendingQuestion?>(null)
    val pendingQuestion: StateFlow<AidenPendingQuestion?> = _pendingQuestion.asStateFlow()

    private val _isRespondingToQuestion = MutableStateFlow(false)
    val isRespondingToQuestion: StateFlow<Boolean> = _isRespondingToQuestion.asStateFlow()

    private val _pendingAttachments = MutableStateFlow<List<AidenAttachmentReference>>(emptyList())
    val pendingAttachments: StateFlow<List<AidenAttachmentReference>> = _pendingAttachments.asStateFlow()

    private val _stagingAttachments = MutableStateFlow<List<AidenStagingAttachment>>(emptyList())
    val stagingAttachments: StateFlow<List<AidenStagingAttachment>> = _stagingAttachments.asStateFlow()

    private val _attachmentUploadStates = MutableStateFlow<Map<String, AidenAttachmentUploadState>>(emptyMap())
    val attachmentUploadStates: StateFlow<Map<String, AidenAttachmentUploadState>> = _attachmentUploadStates.asStateFlow()

    private val stagingLock = Any()
    private val stagingRecords = LinkedHashMap<String, AidenStagingRecord>()

    private val preparationMutex = Mutex()
    private val _preparingAttachmentBatches = MutableStateFlow(0)
    val preparingAttachmentBatches: StateFlow<Int> = _preparingAttachmentBatches.asStateFlow()

    private val _isUploadingAttachment = MutableStateFlow(false)
    val isUploadingAttachment: StateFlow<Boolean> = _isUploadingAttachment.asStateFlow()

    /** How far the attachments being uploaded have got; null while none are. */
    private val _uploadProgress = MutableStateFlow<AidenUploadProgress?>(null)
    val uploadProgress: StateFlow<AidenUploadProgress?> = _uploadProgress.asStateFlow()
    /** Every picked batch sending or waiting its turn, so Stop ends them all. */
    private val attachmentBatchJobs = mutableSetOf<Job>()
    /** The position of the picture [prepareAndUpload] is sending in its batch, and the batch size. */
    private var attachmentBatch: Pair<Int, Int>? = null

    private val _isLoading = MutableStateFlow(false)
    val isLoading: StateFlow<Boolean> = _isLoading.asStateFlow()

    private val _isStarting = MutableStateFlow(false)
    val isStarting: StateFlow<Boolean> = _isStarting.asStateFlow()

    private val _presentedError = MutableStateFlow<String?>(null)
    val presentedError: StateFlow<String?> = _presentedError.asStateFlow()

    // --- New worktree (contract revision 53) ---

    /** The first message starts this chat in a new worktree on the Mac. */
    private val _startsInNewWorktree = MutableStateFlow(false)
    val startsInNewWorktree: StateFlow<Boolean> = _startsInNewWorktree.asStateFlow()

    /** The Mac is making the worktree; the message waits above a Cancel. */
    private val _isSettingUpWorktree = MutableStateFlow(false)
    val isSettingUpWorktree: StateFlow<Boolean> = _isSettingUpWorktree.asStateFlow()

    /** What a `git:read` branch list showed for this chat's workspace, if read. */
    private val _workspaceHasCommits = MutableStateFlow<Boolean?>(null)
    val workspaceHasCommits: StateFlow<Boolean?> = _workspaceHasCommits.asStateFlow()

    private var worktreeSetup: Deferred<AidenChatNewWorktree>? = null
    /** Cancel was chosen for the current setup, even one whose answer had already arrived. */
    private var worktreeSetupCanceled = false

    /**
     * One key per chat and message, so a retry after a lost reply finds the worktree the Mac
     * already made instead of failing on the moved chat.
     */
    private var worktreeAttempt: Pair<String, UUID>? = null

    /** The Mac holds visible messages older than the transcript on screen (`chat-messages-window-v1`). */
    private val _hasOlderMessages = MutableStateFlow(false)
    val hasOlderMessages: StateFlow<Boolean> = _hasOlderMessages.asStateFlow()

    private val _isLoadingEarlierMessages = MutableStateFlow(false)
    val isLoadingEarlierMessages: StateFlow<Boolean> = _isLoadingEarlierMessages.asStateFlow()

    /** Set once a network transcript has been admitted; later reads fold into the pages on screen. */
    private var hasSettledTranscriptWindow = false

    private val _taskProgress = MutableStateFlow<AidenChatTaskProgress?>(null)
    val taskProgress: StateFlow<AidenChatTaskProgress?> = _taskProgress.asStateFlow()

    private val _agentRoster = MutableStateFlow<AidenChatAgentRoster?>(null)
    val agentRoster: StateFlow<AidenChatAgentRoster?> = _agentRoster.asStateFlow()

    private val _selectedAgentRoster = MutableStateFlow<AidenChatAgentRoster?>(null)
    val selectedAgentRoster: StateFlow<AidenChatAgentRoster?> = _selectedAgentRoster.asStateFlow()

    private val _agentRosterHistory = MutableStateFlow<List<AidenChatAgentRoster>>(emptyList())
    /** Current plus a small number of prior turn rosters for the progress sheet. */
    val agentRosterHistory: StateFlow<List<AidenChatAgentRoster>> = _agentRosterHistory.asStateFlow()

    private val _progressConnectionState = MutableStateFlow(ProgressConnectionState.IDLE)
    val progressConnectionState: StateFlow<ProgressConnectionState> = _progressConnectionState.asStateFlow()

    private val _draft = MutableStateFlow("")
    val draft: StateFlow<String> = _draft.asStateFlow()

    private val draftWriteScope = CoroutineScope(SupervisorJob() + ioDispatcher)
    private var draftWriter: AidenDebouncedDraftWriter? = null
    private var draftSession: AidenChatDraftStore.Session? = null
    private val _pendingSend = MutableStateFlow<AidenChatDraftStore.PendingSend?>(null)
    val pendingSend = _pendingSend.asStateFlow()
    private val _sendRecoveryError = MutableStateFlow<String?>(null)
    val sendRecoveryError = _sendRecoveryError.asStateFlow()
    val canRetrySend: Boolean get() = _pendingSend.value?.canRetry() == true && isConnected && !_isStarting.value && !_isSubmittingRunInput.value && (_pendingSend.value?.streamId != null || (activeStreamId == null && (_streamState.value == null || _streamState.value!!.isTerminal)))
    /** The Mac was busy and the saved send will go out again on its own. */
    private val _isWaitingToRetryRateLimitedSend = MutableStateFlow(false)
    val isWaitingToRetryRateLimitedSend: StateFlow<Boolean> = _isWaitingToRetryRateLimitedSend.asStateFlow()
    /**
     * The Mac kept refusing the saved send with a retryable 429 until the automatic resends ran
     * out. Nothing was appended, so Retry is safe.
     */
    private val _isPendingSendRefusedBecauseBusy = MutableStateFlow(false)
    val isPendingSendRefusedBecauseBusy: StateFlow<Boolean> = _isPendingSendRefusedBecauseBusy.asStateFlow()
    private var rateLimitedSendRetries = 0
    private var rateLimitedSendRetryJob: Job? = null
    /** Waits out a retryable 429 before sending again; tests shorten it. */
    internal var rateLimitedSendRetryDelay: suspend (Long) -> Unit = { delay(it) }
    fun discardPendingSend() {
        if (_isStarting.value || _isSubmittingRunInput.value) return
        val session = draftSession ?: return
        cancelRateLimitedSendRetry()
        rateLimitedSendRetries = 0
        viewModelScope.launch {
            try {
                withContext(ioDispatcher) { draftStore.savePendingSend(null, session) }
                _pendingSend.value = null
                _sendRecoveryError.value = null
                turnAttempts.reset()
            } catch (error: Exception) { _presentedError.value = error.localizedMessage }
        }
    }
    private val _hasActiveStream = MutableStateFlow(false)
    val hasActiveStream: StateFlow<Boolean> = _hasActiveStream.asStateFlow()
    private var gapRecoveryStreamId: String? = null
    private var activeStreamId: String? = null
        set(value) {
            if (value != gapRecoveryStreamId) gapRecoveryStreamId = null
            field = value
            _hasActiveStream.value = value != null
        }
    /**
     * The persisted reply of a finished stream, until that stream clears. A done
     * event names it; cancelled and error events do not, so their reply is the
     * newest message carrying that outcome that was not already in the chat.
     */
    private data class EndedReply(
        val streamId: String,
        val messageId: String? = null,
        val outcome: AidenMessageOutcomeStatus? = null,
        val earlierIds: Set<String> = emptySet()
    ) {
        fun isIn(messages: List<AidenChatMessage>): Boolean {
            if (messageId != null) return messages.any { it.id == messageId }
            val last = messages.lastOrNull() ?: return false
            return last.role == AidenChatRole.ASSISTANT && last.outcome?.status == outcome && last.id !in earlierIds
        }
    }
    private fun endedWith(streamId: String, outcome: AidenMessageOutcomeStatus) = EndedReply(
        streamId, outcome = outcome, earlierIds = streamStartMessageIds)
    private var endedReply: EndedReply? = null
    private var streamStartMessageIds: Set<String> = emptySet()
    private var transcriptGeneration = 0L
    private var recoveryWarning: String? = null
    private var streamJob: Job? = null
    private var titleRefreshJob: Job? = null
    private var terminalReconciliationJob: Job? = null
    private var progressObservationJob: Job? = null
    /** Re-reads the transcript while the newest reply's visual snapshots are still being captured. */
    private var visualSnapshotRefreshJob: Job? = null
    private var visualSnapshotRefreshMessageId: String? = null
    private var visualSnapshotRefreshAttempt = 0
    private var progressForeground = false
    private var progressObservationToken = 0L
    private var taskEpoch: String? = null
    private var taskRevision = 0L
    private var agentEpoch: String? = null
    private var agentRevision = 0L
    private var currentRosterTurnId: String? = null
    /** The turn this phone started most recently; the roster announcing it is not a foreign run. */
    private var lastLocalTurnId: String? = null
    private var selectedRosterTurnId: String? = null
    private var agentRosterSelectionTicket = 0L
    private var taskCapabilityDeniedObservationToken: Long? = null
    private var agentCapabilityDeniedObservationToken: Long? = null
    private val turnAttempts = AidenTurnAttemptTracker()
    private val attachmentImageLoadMutex = Mutex()
    private val attachmentImageLoads = mutableMapOf<String, Deferred<ByteArray?>>()
    private val instanceId: String = coordinator.installationStore.activeInstallation?.instanceId ?: ""
    private val deviceId: String = coordinator.installationStore.activeInstallation?.deviceId ?: ""
    /** The pairing this chat was opened under; a re-pair of the same Mac is a different one. */
    private val pairing = coordinator.activePairing
    private val modelPreferenceStore = coordinator.modelPreferenceStore
    private var hasExplicitModelSelection = false
    private var hasUnsentModelPick = false
    private var resolvedWithAgentSlider: Boolean? = null

    /** The Agent Slider this chat offers: the Mac's readable slider, offered and granted. */
    private val agentSliderActive: Boolean
        get() {
            val currentChat = _chat.value ?: return false
            val server = coordinator.serverInfo.value ?: return false
            return AidenAgentSliderResolver.availableSlider(
                chat = currentChat,
                catalog = _catalog.value,
                serverCapabilities = server.serverCapabilities,
                capabilities = server.capabilities
            ) != null
        }
    /** The client the transcript was last read with; a refreshed client rereads it. */
    private var transcriptClient: AidenRemoteClient? = null

    /**
     * The coordinator's current client for this chat's pairing. A Retry or reconnect replaces
     * the client object for the same pairing, and this chat must keep loading and sending with
     * the new one; a switched, removed or re-paired installation yields null, and a response
     * from an earlier client (`activeClient() !== client`) is never applied.
     */
    private fun activeClient(): AidenRemoteClient? =
        coordinator.client.value?.takeIf { coordinator.holdsPairing(pairing) }

    val isReadOnlyPresentation: Boolean
        get() = coordinator.installationStore.activeInstallation == null

    val isConnected: Boolean
        get() = activeClient() != null

    val canReadTaskProgress: Boolean
        get() = coordinator.serverInfo.value?.let { server ->
            // Progress grants are fail-closed. `capabilities` can be the
            // legacy aggregate on /server; only the explicit server grant is
            // authoritative for the new projection.
            server.supportsChatTasks &&
                server.serverCapabilities?.contains(AidenRemoteCapability.TASKS_READ) == true &&
                installationForProgress()?.deviceCapabilities?.contains(AidenRemoteCapability.TASKS_READ) == true
        } == true

    val canReadAgentRoster: Boolean
        get() = coordinator.serverInfo.value?.let { server ->
            server.supportsChatAgents &&
                server.serverCapabilities?.contains(AidenRemoteCapability.AGENTS_READ) == true &&
                installationForProgress()?.deviceCapabilities?.contains(AidenRemoteCapability.AGENTS_READ) == true
        } == true

    private val _interruptingAgentIds = MutableStateFlow<Set<String>>(emptySet())
    /** Public agent IDs with a Stop request in flight. */
    val interruptingAgentIds: StateFlow<Set<String>> = _interruptingAgentIds.asStateFlow()

    /**
     * Stopping one delegated agent needs the Mac's chat-agent-interrupt-v1
     * feature, the negotiated agents:read grant, chat:write, and (for Bot
     * chats) the same Bot write access as stopping the whole run.
     */
    val canInterruptAgents: Boolean
        get() {
            if (isReadOnlyPresentation || !canReadAgentRoster) return false
            if (coordinator.serverInfo.value?.supportsChatAgentInterrupt != true) return false
            val installation = installationForProgress() ?: return false
            val currentChat = _chat.value ?: return false
            return installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE) &&
                (currentChat.botId == null ||
                    (installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_READ) &&
                     installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_WRITE)))
        }

    /** Only a still-running agent in the current turn can be stopped. */
    fun canInterrupt(agent: AidenChatAgent): Boolean =
        canInterruptAgents && !agent.isTerminal &&
            agent.agentId !in _interruptingAgentIds.value &&
            _agentRoster.value?.agents?.any { it.agentId == agent.agentId } == true

    /** Asks the Mac to stop one delegated agent and adopts the refreshed roster it returns. */
    fun interruptAgent(agent: AidenChatAgent) {
        if (!canInterrupt(agent)) return
        val client = activeClient() ?: return
        val agentId = agent.agentId
        _interruptingAgentIds.value = _interruptingAgentIds.value + agentId
        viewModelScope.launch {
            try {
                val roster = client.interruptAgent(chatId, agentId)
                if (activeClient() !== client || coordinator.activeInstanceId != instanceId) return@launch
                acceptAgentRoster(roster)
            } catch (error: Exception) {
                if (error is CancellationException) throw error
                if (isProgressCredentialRevoked(error)) {
                    clearProgressState()
                    if (coordinator.installationStore.activeInstallation?.instanceId == instanceId) {
                        coordinator.removeInstallation(instanceId)
                    }
                } else if (activeClient() === client) {
                    _presentedError.value = if (isProgressCapabilityDenied(error)) {
                        "This device can no longer stop agents on this Mac."
                    } else {
                        "Stop was not confirmed. Check the agent before trying again."
                    }
                }
            } finally {
                _interruptingAgentIds.value = _interruptingAgentIds.value - agentId
            }
        }
    }

    val canSend: Boolean
        get() = !isReadOnlyPresentation && _pendingSend.value == null && _sendRecoveryError.value == null && isConnected && !_isStarting.value && activeStreamId == null &&
                _preparingAttachmentBatches.value == 0 && !_isUploadingAttachment.value &&
                _stagingAttachments.value.isEmpty() &&
                (_streamState.value == null || _streamState.value!!.isTerminal) &&
                !isHeldByForkSummary &&
                (_draft.value.trim().isNotEmpty() || _pendingAttachments.value.isNotEmpty())

    fun setStartsInNewWorktree(on: Boolean) {
        _startsInNewWorktree.value = on
    }

    val offersNewWorktree: Boolean
        get() = !isReadOnlyPresentation && AidenNewWorktreeAvailability.isOffered(
            chat = _chat.value,
            workspace = coordinator.workspaces.value.firstOrNull { it.id == _chat.value?.workspaceId },
            server = coordinator.serverInfo.value,
            hasCommits = _workspaceHasCommits.value
        )

    /**
     * Reads the workspace's branches when this phone holds `git:read`, so New worktree is hidden
     * for a folder that is not a repository or has no commits. Without the grant, or when the
     * read fails, the Mac decides.
     */
    suspend fun refreshNewWorktreeRepository() {
        val currentChat = _chat.value ?: return
        val server = coordinator.serverInfo.value ?: return
        if (isReadOnlyPresentation || currentChat.isBotChat || currentChat.messages.isNotEmpty() ||
            !server.supportsNewWorktrees || !server.capabilities.contains(AidenRemoteCapability.GIT_READ)
        ) return
        val client = activeClient() ?: return
        val workspaceId = currentChat.workspaceId
        val result = try {
            client.gitBranches(workspaceId)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            return
        }
        if (activeClient() !== client || _chat.value?.workspaceId != workspaceId) return
        _workspaceHasCommits.value = AidenNewWorktreeAvailability.hasCommits(result)
    }

    /**
     * Stops waiting for the worktree. The message goes back to the composer. If the Mac finishes
     * anyway, the chat is in the worktree next time it loads, still empty.
     */
    fun cancelWorktreeSetup() {
        val setup = worktreeSetup ?: return
        worktreeSetupCanceled = true
        setup.cancel()
    }

    // --- Fork (contract revision 21) ---

    /** A fork waits for a pending summary, and a failed one blocks turns until retried or skipped. */
    val isHeldByForkSummary: Boolean
        get() = _chat.value?.forkedFrom?.summary?.holdsTurns == true

    private val _isForking = MutableStateFlow(false)
    val isForking: StateFlow<Boolean> = _isForking.asStateFlow()

    private val _forkNavigation = MutableStateFlow<String?>(null)
    /** The new fork to open. The screen navigates, then calls [consumeForkNavigation]. */
    val forkNavigation: StateFlow<String?> = _forkNavigation.asStateFlow()

    private val _isUpdatingForkSummary = MutableStateFlow(false)
    val isUpdatingForkSummary: StateFlow<Boolean> = _isUpdatingForkSummary.asStateFlow()

    private val _forkSource = MutableStateFlow<AidenChatForkSource?>(null)
    /** How the lineage row names the source; null when this chat is not a fork. */
    val forkSource: StateFlow<AidenChatForkSource?> = _forkSource.asStateFlow()

    private var forkAttempt: Pair<AidenChatForkAttempt, UUID>? = null

    private val _continueInNewChatOffer = MutableStateFlow<AidenContinueInNewChatOffer?>(null)
    /**
     * Revision 64: the Mac refused the last send because this chat's folder is gone and offers to
     * continue the whole chat in a new chat elsewhere. Null without that offer.
     */
    val continueInNewChatOffer: StateFlow<AidenContinueInNewChatOffer?> = _continueInNewChatOffer.asStateFlow()

    /** The last Continue request (revision, workspace); an unknown outcome replays its key. */
    private var continueAttempt: Pair<Pair<String, String>, UUID>? = null
    private var forkSummaryPollJob: Job? = null
    private var forkSourceJob: Job? = null
    private var resolvedForkSourceId: String? = null

    private fun canWriteChats(): Boolean {
        if (isReadOnlyPresentation || !isConnected) return false
        val installation = coordinator.installationStore.activeInstallation
            ?.takeIf { it.instanceId == instanceId && it.deviceId == deviceId } ?: return false
        return installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE)
    }

    /** Bot chats are never forked, and nothing forks while this device runs a turn here. */
    val canFork: Boolean
        get() {
            val currentChat = _chat.value ?: return false
            return !currentChat.isBotChat && coordinator.serverInfo.value?.supportsChatFork == true &&
                canWriteChats() && !_isStarting.value && activeStreamId == null &&
                (_streamState.value == null || _streamState.value!!.isTerminal)
        }

    val canForkWithSummary: Boolean
        get() = canFork && coordinator.serverInfo.value?.supportsChatForkSummary == true

    /** Retry, Continue without summary, and Cancel on this fork's summary card. */
    val canManageForkSummary: Boolean
        get() = _chat.value?.forkedFrom?.summary != null &&
            coordinator.serverInfo.value?.supportsChatForkSummary == true && canWriteChats()

    /**
     * Forks this chat at [messageId]. Once the Mac created the fork, this
     * caches it, seeds its composer from any `prefill`, and publishes it to
     * [forkNavigation]. Retrying a fork whose outcome is unknown (the response
     * was lost) reuses its idempotency key, so it cannot create a second copy;
     * any error response the Mac settled starts the next try with a new key.
     */
    fun fork(
        messageId: String,
        position: AidenChatForkPosition,
        withSummary: Boolean = false,
        summaryFocus: String? = null
    ) {
        if (_isForking.value || !canFork || (withSummary && !canForkWithSummary)) return
        val client = activeClient() ?: return
        val source = _chat.value ?: return
        val eligible = when (position) {
            AidenChatForkPosition.AFTER -> if (withSummary) {
                AidenChatForkEligibility.canForkWithSummary(source.messages, messageId)
            } else {
                AidenChatForkEligibility.canForkFrom(source.messages, messageId)
            }
            AidenChatForkPosition.BEFORE ->
                !withSummary && AidenChatForkEligibility.canEditInFork(source.messages, messageId)
        }
        if (!eligible) return
        // Persistence authority is fixed before the request, like send(): an
        // unpair (or a re-pair of the same Mac) while it is in flight retires
        // it, so the handoff cannot recreate the removed pairing's fork,
        // draft or staged attachments.
        val pairingCreatedAt = pairingCreatedAt() ?: return
        val writeToken = chatCache.reserveChatWrite()
        val draftAuthority = draftStore.purgeAuthority(instanceId)
        val focus = summaryFocus?.trim()
            ?.takeIf { withSummary && it.isNotEmpty() }
            ?.take(AidenRemoteProtocol.MAX_FORK_SUMMARY_FOCUS_LENGTH)
        val attempt = AidenChatForkAttempt(source.revision, messageId, position, withSummary, focus)
        val idempotencyKey = forkAttempt?.takeIf { it.first == attempt }?.second ?: UUID.randomUUID()
        forkAttempt = attempt to idempotencyKey
        _isForking.value = true
        _presentedError.value = null
        viewModelScope.launch {
            try {
                val result = client.forkChat(
                    chatId, source.revision, messageId, position,
                    withSummary = withSummary,
                    summaryFocus = focus,
                    idempotencyKey = idempotencyKey
                )
                forkAttempt = null
                val fork = result.chat
                fun handoffRetained() = activeClient() === client &&
                    isPairingRetained(pairingCreatedAt) &&
                    chatCache.isChatWriteRetained(instanceId, fork.id, writeToken) &&
                    draftStore.isCurrent(draftAuthority)
                if (!handoffRetained()) return@launch
                withContext(ioDispatcher) {
                    runCatching { chatCache.saveChat(fork, instanceId, writeToken) }
                    result.prefill?.let { prefill ->
                        runCatching {
                            if (prefill.text.isNotEmpty()) draftStore.setDraft(fork.id, prefill.text, draftAuthority)
                            draftStore.stageAttachments(fork.id, prefill.attachments, draftAuthority)
                        }
                    }
                }
                // The pairing may have been removed while the writes ran.
                if (!handoffRetained()) return@launch
                _forkNavigation.value = fork.id
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (!AidenChatForkErrors.isOutcomeUnknown(e)) forkAttempt = null
                if (activeClient() !== client) return@launch
                _presentedError.value = AidenChatForkErrors.forkMessage(e)
                if (AidenChatForkErrors.isRevisionConflict(e)) loadChat()
            } finally {
                _isForking.value = false
            }
        }
    }

    /**
     * Revision 64: continues this chat, whose folder is gone, in a new chat in [workspaceId]. Once
     * the Mac created it, this caches the new chat and publishes it to [forkNavigation]; this chat
     * stays as it is. A failure shows the Mac's own sentence. A retry whose outcome is unknown
     * reuses its idempotency key, so it cannot make a second chat.
     */
    fun continueInNewChat(workspaceId: String) {
        if (_isForking.value || _continueInNewChatOffer.value == null || !canWriteChats()) return
        val client = activeClient() ?: return
        val source = _chat.value ?: return
        if (source.isBotChat || workspaceId == source.workspaceId) return
        val pairingCreatedAt = pairingCreatedAt() ?: return
        val writeToken = chatCache.reserveChatWrite()
        val attempt = source.revision to workspaceId
        val idempotencyKey = continueAttempt?.takeIf { it.first == attempt }?.second ?: UUID.randomUUID()
        continueAttempt = attempt to idempotencyKey
        _isForking.value = true
        viewModelScope.launch {
            try {
                val result = client.continueChatInNewChat(chatId, source.revision, workspaceId, idempotencyKey)
                continueAttempt = null
                val created = result.chat
                fun handoffRetained() = activeClient() === client &&
                    isPairingRetained(pairingCreatedAt) &&
                    chatCache.isChatWriteRetained(instanceId, created.id, writeToken)
                if (!handoffRetained()) return@launch
                withContext(ioDispatcher) { runCatching { chatCache.saveChat(created, instanceId, writeToken) } }
                if (!handoffRetained()) return@launch
                _continueInNewChatOffer.value = null
                _presentedError.value = null
                _forkNavigation.value = created.id
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (!AidenChatForkErrors.isOutcomeUnknown(e)) continueAttempt = null
                if (activeClient() !== client) return@launch
                if (!AidenContinueInNewChat.offerSurvives(e)) _continueInNewChatOffer.value = null
                _presentedError.value = AidenContinueInNewChat.failureMessage(e)
                if (AidenChatForkErrors.isRevisionConflict(e)) loadChat()
            } finally {
                _isForking.value = false
            }
        }
    }

    /** When this view's pairing was created; a re-pair of the same Mac has a new one. */
    private fun pairingCreatedAt(): Instant? = coordinator.installationStore.installations.value
        .firstOrNull { it.instanceId == instanceId && it.deviceId == deviceId }?.createdAt

    private fun isPairingRetained(createdAt: Instant): Boolean =
        coordinator.installationStore.installations.value.any {
            it.instanceId == instanceId && it.deviceId == deviceId && it.createdAt == createdAt
        }

    fun finishImageArrivalReveal(generationId: String) {
        _imageArrivalRevealGenerationIds.update { it - generationId }
    }

    fun consumeForkNavigation(forkChatId: String) {
        if (_forkNavigation.value == forkChatId) _forkNavigation.value = null
    }

    fun retryForkSummary() = runForkSummaryAction { client -> client.retryForkSummary(chatId) }

    fun skipForkSummary() = runForkSummaryAction { client -> client.skipForkSummary(chatId) }

    /** A cancelled summary fails; the refreshed chat then offers Retry and Continue without summary. */
    fun cancelForkSummary() = runForkSummaryAction { client ->
        client.cancelForkSummary(chatId)
        null
    }

    private fun runForkSummaryAction(action: suspend (AidenRemoteClient) -> AidenChat?) {
        if (_isUpdatingForkSummary.value || !canManageForkSummary) return
        val client = activeClient() ?: return
        _isUpdatingForkSummary.value = true
        _presentedError.value = null
        viewModelScope.launch {
            try {
                val writeToken = chatCache.reserveChatWrite()
                val updated = action(client) ?: client.chat(chatId)
                if (activeClient() !== client) return@launch
                acceptRemoteChat(updated, writeToken, scheduleTitleRefresh = false)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (activeClient() !== client) return@launch
                // The summary already moved on (finished, retried or skipped
                // elsewhere), so the current chat is the answer.
                if (AidenChatForkErrors.isSummaryMovedOn(e)) {
                    reconcileChat()
                } else {
                    _presentedError.value = e.localizedMessage
                }
            } finally {
                _isUpdatingForkSummary.value = false
            }
        }
    }

    /** A pending summary settles on the Mac; poll the chat until it does. */
    private fun ensureForkSummaryPolling() {
        if (forkSummaryPollJob?.isActive == true) return
        val client = activeClient() ?: return
        forkSummaryPollJob = viewModelScope.launch {
            var attempt = 0
            while (_chat.value?.forkedFrom?.summary?.state == AidenChatForkSummaryState.PENDING &&
                activeClient() === client
            ) {
                delay(FORK_SUMMARY_POLL_MILLIS[attempt.coerceAtMost(FORK_SUMMARY_POLL_MILLIS.lastIndex)])
                attempt++
                if (_isStarting.value || _isUpdatingForkSummary.value) continue
                val generation = transcriptGeneration
                try {
                    val writeToken = chatCache.reserveChatWrite()
                    val remote = client.chat(chatId)
                    if (generation != transcriptGeneration || activeClient() !== client) continue
                    acceptRemoteChat(remote, writeToken, scheduleTitleRefresh = false)
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    // A transient read failure keeps polling on the backoff.
                }
            }
        }
    }

    /** Names the source from the local cache, else asks the Mac once. A 404 means it was deleted. */
    private fun resolveForkSource(lineage: AidenChatForkLineage?) {
        val sourceId = lineage?.chatId
        if (sourceId == null) {
            forkSourceJob?.cancel()
            resolvedForkSourceId = null
            _forkSource.value = null
            return
        }
        if (resolvedForkSourceId == sourceId) return
        resolvedForkSourceId = sourceId
        forkSourceJob?.cancel()
        _forkSource.value = AidenChatForkSource.Resolving(sourceId)
        forkSourceJob = viewModelScope.launch {
            val cachedTitle = withContext(ioDispatcher) {
                chatCache.getChat(sourceId)?.title
                    ?: instanceId.takeIf { it.isNotEmpty() }?.let { id ->
                        runCatching { chatCache.loadSummaries(id) }.getOrNull()
                            ?.firstOrNull { it.id == sourceId }?.title
                    }
            }
            if (cachedTitle != null) {
                _forkSource.value = AidenChatForkSource.Named(sourceId, cachedTitle)
                return@launch
            }
            val client = activeClient()
            _forkSource.value = if (client == null) {
                AidenChatForkSource.Unknown(sourceId)
            } else try {
                AidenChatForkSource.Named(sourceId, client.chat(sourceId).title)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (AidenChatForkErrors.isNotFound(e)) AidenChatForkSource.Deleted(sourceId)
                else AidenChatForkSource.Unknown(sourceId)
            }
        }
    }

    init {
        val currentInstanceId = instanceId
        if (currentInstanceId.isNotEmpty()) {
            val session = draftStore.beginSession(currentInstanceId, chatId)
            draftSession = session
            try { _pendingSend.value = draftStore.loadPendingSend(session, deviceId) }
            catch (_: Exception) { _sendRecoveryError.value = "The saved send could not be read. Check the conversation on your desktop before dismissing it and sending again." }
            draftWriter = AidenDebouncedDraftWriter(draftWriteScope) { text -> draftStore.save(text, session) }
            val savedText = draftStore.load(session)
            if (!savedText.isNullOrEmpty()) {
                _draft.value = savedText
            }
            val cachedChat = chatCache.loadChat(currentInstanceId, chatId)
            if (cachedChat != null) {
                _chat.value = cachedChat
            }
            // "Edit in fork" restaged these for this new chat. Expired ones
            // can no longer be sent and are dropped.
            val staged = draftStore.takeStagedAttachments(currentInstanceId, chatId)
                .filter { it.isValid() }
                .take(AidenRemoteProtocol.MAX_FORK_PREFILL_ATTACHMENTS)
            if (staged.isNotEmpty()) _pendingAttachments.value = staged
        }
        viewModelScope.launch {
            _chat.map { it?.forkedFrom }.distinctUntilChanged().collect { lineage ->
                resolveForkSource(lineage)
                if (lineage?.summary?.state == AidenChatForkSummaryState.PENDING) ensureForkSummaryPolling()
            }
        }
        loadChat()
        loadCatalog()
        // `/server` can grant or drop chat:agent-slider after the catalog loaded; resolve again so
        // the chat runs at the slider's exact level (or the model menu's derived one) either way.
        viewModelScope.launch {
            coordinator.serverInfo
                .map { server ->
                    server?.serverCapabilities?.contains(AidenRemoteCapability.CHAT_AGENT_SLIDER) == true &&
                        server.capabilities.contains(AidenRemoteCapability.CHAT_AGENT_SLIDER)
                }
                .distinctUntilChanged()
                .collect { if (_catalog.value != null) resolveModelSelection() }
        }
        // A reconnect gives the pairing a new client: reread the transcript with it so a chat
        // opened while the Mac was unreachable fills in once Retry succeeds.
        viewModelScope.launch {
            coordinator.client.collect { client ->
                if (client != null && client !== transcriptClient && activeClient() === client) loadChat()
            }
        }
        // The answered line belongs to one approval in one run.
        viewModelScope.launch {
            _pendingApproval.collect { next ->
                if (next != null) _answeredApproval.update { line -> line?.takeIf { it.approvalId == next.id } }
            }
        }
        viewModelScope.launch {
            _streamState.collect { state -> if (state?.isTerminal == true) _answeredApproval.value = null }
        }
        resumeActiveStreamIfNeeded()
        viewModelScope.launch {
            _streamState.collect { state ->
                _runInputMode.value = AidenRunInputPresentation.stickyMode(
                    _runInputMode.value,
                    isStreaming = state != null && !state.isTerminal
                )
            }
        }
        viewModelScope.launch {
            combine(
                _streamState,
                _liveText,
                _activityTimeline,
                _pendingApproval,
                _pendingQuestion
            ) { state, text, timeline, approval, question ->
                LiveNotificationInput(
                    state = state,
                    responseText = text,
                    timeline = timeline,
                    pendingApprovalId = approval?.id,
                    pendingQuestion = question
                )
            }.throttleLatest(LIVE_NOTIFICATION_PERIOD_MILLIS) { input ->
                val state = input.state
                state == null || state.isTerminal || state == AidenStreamState.WAITING_FOR_APPROVAL
            }.collect { input ->
                publishLiveNotification(input)
            }
        }
    }

    private fun installationForProgress(): AidenInstallation? {
        val installation = coordinator.installationStore.activeInstallation
        return installation?.takeIf {
            it.instanceId == instanceId && it.deviceId == deviceId && activeClient() != null
        }
    }

    /**
     * Quiet Open Chat: while this conversation is on screen its ambient
     * notification stays quiet; blocking kinds still post. Mirrors iOS.
     */
    private var isChatForegrounded = false

    fun setChatForegrounded(foregrounded: Boolean) {
        isChatForegrounded = foregrounded
        if (foregrounded) {
            liveNotificationManager?.dismissNotification(chatId)
            _chat.value?.let(::reportChatViewed)
        }
    }

    /** Attach the standalone chat progress stream while the detail screen is foregrounded. */
    fun startProgressObservation() {
        progressForeground = true
        reconcileProgressAccess()
        // Contract revision 24: follow a run started elsewhere. It outlives the
        // foreground so the live notification keeps updating until it ends.
        startForeignRunObservation()
        startForeignRunProbe()
        if (progressObservationJob?.isActive == true) return
        progressObservationToken += 1
        if (coordinator.serverInfo.value != null && !canReadTaskProgress && !canReadAgentRoster && !canReadAppControls) {
            _progressConnectionState.value = ProgressConnectionState.UNAVAILABLE
            return
        }
        val observationToken = progressObservationToken
        progressObservationJob = viewModelScope.launch {
            observeProgressUntilBackground(observationToken)
        }
    }

    /** Stop SSE work in the background but preserve the last authoritative snapshot. */
    fun stopProgressObservation() {
        progressForeground = false
        progressObservationToken += 1
        progressObservationJob?.cancel()
        progressObservationJob = null
        foreignRunProbeJob?.cancel()
        foreignRunProbeJob = null
        _progressConnectionState.value = when {
            _taskProgress.value != null || _agentRoster.value != null -> ProgressConnectionState.LAST_KNOWN
            canReadTaskProgress || canReadAgentRoster || canReadAppControls -> ProgressConnectionState.IDLE
            else -> ProgressConnectionState.UNAVAILABLE
        }
    }

    private suspend fun observeProgressUntilBackground(observationToken: Long) {
        val recovery = AidenStreamNetworkRecovery(networkAvailability, nowMilliseconds = recoveryClock)
        var cursor = 0
        var cursorEpoch: String? = null
        while (progressForeground && progressObservationToken == observationToken && coroutineContext.isActive) {
            val client = activeClient()
            if (client == null || (!canReadTaskProgress && !canReadAgentRoster && !canReadAppControls)) {
                _progressConnectionState.value = if (_taskProgress.value != null || _agentRoster.value != null) {
                    ProgressConnectionState.LAST_KNOWN
                } else {
                    ProgressConnectionState.UNAVAILABLE
                }
                return
            }

            try {
                recovery.shouldProbeAfterStreamFailure { }
                if (!isProgressContextCurrent(client, observationToken)) return
                _progressConnectionState.value = ProgressConnectionState.CONNECTING
                // Hydrate authoritative snapshots before opening the journal.
                // The server sends a fresh snapshot on subscribe as well, so an
                // update between these reads and the connection cannot be lost.
                if (canReadTaskProgress && taskCapabilityDeniedObservationToken != observationToken) {
                    try {
                        val snapshot = client.chatTasks(chatId)
                        if (!isProgressContextCurrent(client, observationToken) || !canReadTaskProgress) return
                        acceptTaskProgress(snapshot)
                    } catch (error: CancellationException) {
                        throw error
                    } catch (error: Exception) {
                        if (isProgressCredentialRevoked(error)) throw error
                        if (isProgressCapabilityDenied(error)) {
                            clearTaskProgressState()
                            taskCapabilityDeniedObservationToken = observationToken
                        }
                        // Keep a last-known task snapshot while a transient read fails.
                    }
                }
                if (canReadAgentRoster && agentCapabilityDeniedObservationToken != observationToken) {
                    try {
                        val snapshot = client.chatAgents(chatId)
                        if (!isProgressContextCurrent(client, observationToken) || !canReadAgentRoster) return
                        acceptAgentRoster(snapshot)
                    } catch (error: CancellationException) {
                        throw error
                    } catch (error: Exception) {
                        if (isProgressCredentialRevoked(error)) throw error
                        if (isProgressCapabilityDenied(error)) {
                            clearAgentRosterState()
                            agentCapabilityDeniedObservationToken = observationToken
                        }
                        // Keep a last-known roster while a transient read fails.
                    }
                }

                // A warm cursor is scoped to the host epoch; a restart hydrates anew.
                val canObserveTasks = canReadTaskProgress && taskCapabilityDeniedObservationToken != observationToken
                val canObserveAgents = canReadAgentRoster && agentCapabilityDeniedObservationToken != observationToken
                if (!canObserveTasks && !canObserveAgents && !canReadAppControls) {
                    _progressConnectionState.value = if (_taskProgress.value != null || _agentRoster.value != null) {
                        ProgressConnectionState.LAST_KNOWN
                    } else {
                        ProgressConnectionState.UNAVAILABLE
                    }
                    return
                }
                client.progressEvents(chatId, after = cursor, epoch = cursorEpoch, onOpen = { resumed ->
                    if (resumed && isProgressContextCurrent(client, observationToken)) {
                        _progressConnectionState.value = ProgressConnectionState.LIVE
                    }
                }).collect { event ->
                    if (!isProgressContextCurrent(client, observationToken) || event.streamId != chatId) return@collect
                    var accepted = false
                    when (event.type) {
                        AidenRemoteEventType.TASK_UPDATE -> if (
                            canReadTaskProgress && taskCapabilityDeniedObservationToken != observationToken
                        ) {
                            event.payload?.taskProgress?.let {
                                acceptTaskProgress(it)
                                accepted = true
                            }
                        }
                        AidenRemoteEventType.AGENTS_UPDATE -> if (
                            canReadAgentRoster && agentCapabilityDeniedObservationToken != observationToken
                        ) {
                            event.payload?.agentRoster?.let {
                                acceptAgentRoster(it)
                                accepted = true
                            }
                        }
                        AidenRemoteEventType.APP_CONTROLS_CHANGED -> if (canReadAppControls) {
                            appControlsRefreshJob?.cancel()
                            appControlsRefreshJob = viewModelScope.launch {
                                kotlinx.coroutines.coroutineScope {
                                    launch { appControlsCache.refresh(::readAppControls) }
                                    launch { appProposalsCache.refresh(::readAppProposal) }
                                }
                            }
                            accepted = true
                        }
                        else -> Unit
                    }
                    if (accepted) {
                        cursor = event.sequence
                        // app_controls_changed carries only a revision, so it keeps the
                        // epoch the same journal's snapshots already named.
                        cursorEpoch = if (event.type == AidenRemoteEventType.APP_CONTROLS_CHANGED) {
                            cursorEpoch
                        } else {
                            event.payload?.taskProgress?.epoch ?: event.payload?.agentRoster?.epoch
                        }
                        recovery.recordHealthy()
                        _progressConnectionState.value = ProgressConnectionState.LIVE
                    }
                }
                if (progressForeground && progressObservationToken == observationToken) {
                    // Owner consent can close the stream without an HTTP error.
                    appControlsCache.clearSnapshots()
                    appProposalsCache.clearViews()
                    _progressConnectionState.value = if (_taskProgress.value != null || _agentRoster.value != null) {
                        ProgressConnectionState.LAST_KNOWN
                    } else {
                        ProgressConnectionState.UNAVAILABLE
                    }
                    recovery.recoverAfterProbeFailure(onBackoff = {}, onWaiting = {})
                }
            } catch (error: Exception) {
                if (error is CancellationException) return
                if (isProgressContextCurrent(client, observationToken)) {
                    appControlsCache.clearSnapshots()
                    appProposalsCache.clearViews()
                }
                if (isProgressCredentialRevoked(error)) {
                    clearProgressState()
                    if (coordinator.installationStore.activeInstallation?.instanceId == instanceId) {
                        coordinator.removeInstallation(instanceId)
                    }
                    return
                }
                if (isProgressCapabilityDenied(error)) {
                    clearProgressState()
                    return
                }
                _progressConnectionState.value = if (_taskProgress.value != null || _agentRoster.value != null) {
                    ProgressConnectionState.LAST_KNOWN
                } else {
                    ProgressConnectionState.UNAVAILABLE
                }
                // A full progress-connection pool answers 429 with a delay;
                // reconnecting sooner would only be refused again.
                recovery.recoverAfterProbeFailure(
                    minimumDelayMilliseconds = AidenStreamNetworkRecovery.serverRequestedDelayMilliseconds(error),
                    onBackoff = {},
                    onWaiting = {}
                )
            }
        }
    }

    private fun isProgressContextCurrent(client: AidenRemoteClient, observationToken: Long): Boolean =
        progressForeground && progressObservationToken == observationToken &&
            activeClient() === client && coordinator.activeInstanceId == instanceId &&
            coordinator.installationStore.activeInstallation?.deviceId == deviceId

    private fun isProgressCredentialRevoked(error: Throwable): Boolean {
        val serverError = error as? sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException.Server ?: return false
        return serverError.isCredentialRevoked
    }

    private fun isProgressCapabilityDenied(error: Throwable): Boolean {
        val serverError = error as? sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException.Server ?: return false
        return serverError.statusCode == 403 &&
            serverError.body.code == sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode.CAPABILITY_DENIED
    }

    private fun clearProgressState() {
        agentRosterSelectionTicket += 1
        _taskProgress.value = null
        _agentRoster.value = null
        _selectedAgentRoster.value = null
        _agentRosterHistory.value = emptyList()
        taskEpoch = null
        taskRevision = 0L
        agentEpoch = null
        agentRevision = 0L
        currentRosterTurnId = null
        selectedRosterTurnId = null
        taskCapabilityDeniedObservationToken = null
        agentCapabilityDeniedObservationToken = null
        _progressConnectionState.value = ProgressConnectionState.UNAVAILABLE
        appControlsRefreshJob?.cancel()
        appControlsRefreshJob = null
        appControlsCache.clearSnapshots()
        appProposalsCache.clearViews()
    }

    private fun clearTaskProgressState() {
        _taskProgress.value = null
        taskEpoch = null
        taskRevision = 0L
        if (_agentRoster.value == null) _progressConnectionState.value = ProgressConnectionState.UNAVAILABLE
    }

    private fun clearAgentRosterState() {
        agentRosterSelectionTicket += 1
        _agentRoster.value = null
        _selectedAgentRoster.value = null
        _agentRosterHistory.value = emptyList()
        agentEpoch = null
        agentRevision = 0L
        currentRosterTurnId = null
        selectedRosterTurnId = null
        if (_taskProgress.value == null) _progressConnectionState.value = ProgressConnectionState.UNAVAILABLE
    }

    /** Drop cached projections as soon as the negotiated read gate disappears. */
    fun reconcileProgressAccess() {
        // A fresh /server response starts a new negotiation view. A prior
        // capability denial is scoped to the old observation and may be
        // retried after the server confirms the grant again.
        taskCapabilityDeniedObservationToken = null
        agentCapabilityDeniedObservationToken = null
        // Run observation depends on the negotiated run grants, not progress.
        retryForeignRunObservation()
        // Losing roster access leaves no turn signal, so probe instead.
        startForeignRunProbe()
        val keepTasks = canReadTaskProgress
        val keepAgents = canReadAgentRoster
        if (!keepTasks && !keepAgents) {
            clearProgressState()
            return
        }
        if (!keepTasks) {
            _taskProgress.value = null
            taskEpoch = null
            taskRevision = 0L
        }
        if (!keepAgents) {
            agentRosterSelectionTicket += 1
            _agentRoster.value = null
            _selectedAgentRoster.value = null
            _agentRosterHistory.value = emptyList()
            agentEpoch = null
            agentRevision = 0L
            currentRosterTurnId = null
            selectedRosterTurnId = null
        }
        _progressConnectionState.value = if (keepTasks || keepAgents) {
            ProgressConnectionState.IDLE
        } else {
            ProgressConnectionState.UNAVAILABLE
        }
    }

    private fun progressRetryDelay(attempt: Int): Long =
        (500L * (1L shl attempt.coerceIn(0, 5))).coerceAtMost(8_000L)

    private fun acceptTaskProgress(snapshot: AidenChatTaskProgress) {
        if (snapshot.chatId != chatId) return
        if (!AidenProgressFencing.accepts(taskEpoch, taskRevision, snapshot.epoch, snapshot.revision)) return
        if (taskEpoch != snapshot.epoch) taskRevision = 0L
        taskEpoch = snapshot.epoch
        taskRevision = snapshot.revision
        _taskProgress.value = snapshot
    }

    private fun acceptAgentRoster(snapshot: AidenChatAgentRoster, historical: Boolean = false): Boolean {
        if (snapshot.chatId != chatId) return false
        val key = AidenProgressFencing.rosterKey(snapshot.epoch, snapshot.turnId)
        if (!historical) {
            if (!AidenProgressFencing.accepts(agentEpoch, agentRevision, snapshot.epoch, snapshot.revision)) return false
            val hadRoster = agentEpoch != null
            if (agentEpoch != null && agentEpoch != snapshot.epoch) {
                agentRosterSelectionTicket += 1
                _agentRosterHistory.value = emptyList()
                selectedRosterTurnId = null
                _selectedAgentRoster.value = null
                agentRevision = 0L
            }
            agentEpoch = snapshot.epoch
            agentRevision = snapshot.revision
            val previousTurnId = currentRosterTurnId
            currentRosterTurnId = snapshot.turnId
            _agentRoster.value = snapshot
            if (snapshot.turnId != null && snapshot.turnId != previousTurnId &&
                snapshot.turnId != lastLocalTurnId
            ) {
                // A turn started on the Mac: follow it if nothing is attached. This
                // phone's own turn can be announced after its stream has ended. The
                // first snapshot may name a run registered after the opening lookup
                // was answered, so it is looked up once more, without the retry.
                announceForeignRunTurn(retryNotFound = hadRoster)
            }
            if (selectedRosterTurnId == null || selectedRosterTurnId == previousTurnId || selectedRosterTurnId == snapshot.turnId) {
                selectedRosterTurnId = snapshot.turnId
                _selectedAgentRoster.value = snapshot
            }
        } else {
            if (snapshot.epoch != agentEpoch) return false
            // A retained-turn fetch can resolve after a fresher snapshot for the
            // same turn was already applied. Revisions are ordered within an
            // epoch:turn key, so never let a late response move history or the
            // user's selected roster backwards.
            val existing = _agentRosterHistory.value.firstOrNull {
                AidenProgressFencing.rosterKey(it.epoch, it.turnId) == key
            }
            if (existing != null && !AidenProgressFencing.accepts(
                    existing.epoch, existing.revision, snapshot.epoch, snapshot.revision
                )
            ) return false
        }
        val updated = buildList {
            add(snapshot)
            addAll(_agentRosterHistory.value.filter {
                AidenProgressFencing.rosterKey(it.epoch, it.turnId) != key
            })
        }.take(MAX_AGENT_ROSTER_HISTORY)
        _agentRosterHistory.value = updated
        if (historical && selectedRosterTurnId == snapshot.turnId) {
            _selectedAgentRoster.value = snapshot
        }
        return true
    }

    /** Select a current or retained turn; an absent retained turn is fetched by opaque ID. */
    fun selectAgentRosterTurn(turnId: String?) {
        val selectionTicket = ++agentRosterSelectionTicket
        if (!canReadAgentRoster) {
            selectedRosterTurnId = null
            _selectedAgentRoster.value = null
            return
        }
        if (turnId == null) {
            selectedRosterTurnId = null
            _selectedAgentRoster.value = _agentRoster.value
            return
        }
        val cached = AidenProgressFencing.retainedRoster(
            _agentRosterHistory.value,
            agentEpoch,
            turnId
        )
        // Fence a current-turn refresh immediately, even while the selected
        // historical roster is being fetched. Otherwise its late response can
        // briefly replace the user's chosen turn in the sheet.
        selectedRosterTurnId = turnId
        _selectedAgentRoster.value = cached
        val client = activeClient() ?: return
        viewModelScope.launch {
            try {
                val roster = client.chatAgents(chatId, turnId)
                if (activeClient() !== client || coordinator.activeInstanceId != instanceId ||
                    coordinator.installationStore.activeInstallation?.deviceId != deviceId ||
                    agentRosterSelectionTicket != selectionTicket
                ) return@launch
                if (acceptAgentRoster(roster, historical = true)) {
                    selectedRosterTurnId = turnId
                    _selectedAgentRoster.value = roster
                } else {
                    // The fetch resolved to a stale snapshot: keep the newer
                    // cached roster for this turn instead of regressing it.
                    selectedRosterTurnId = turnId
                    _selectedAgentRoster.value = AidenProgressFencing.retainedRoster(
                        _agentRosterHistory.value,
                        agentEpoch,
                        turnId
                    )
                }
            } catch (error: Exception) {
                if (isProgressCredentialRevoked(error)) {
                    clearProgressState()
                    if (coordinator.installationStore.activeInstallation?.instanceId == instanceId) {
                        coordinator.removeInstallation(instanceId)
                    }
                } else if (isProgressCapabilityDenied(error)) {
                    clearAgentRosterState()
                    agentCapabilityDeniedObservationToken = progressObservationToken
                } else if (error !is CancellationException && agentRosterSelectionTicket == selectionTicket) {
                    _presentedError.value = "That agent session is no longer available."
                }
            }
        }
    }

    override fun onCleared() {
        progressForeground = false
        progressObservationToken += 1
        progressObservationJob?.cancel()
        foreignRunProbeJob?.cancel()
        foreignRunJob?.cancel()
        discardForeignTranscript()
        streamJob?.cancel()
        titleRefreshJob?.cancel()
        terminalReconciliationJob?.cancel()
        visualSnapshotRefreshJob?.cancel()
        forkSummaryPollJob?.cancel()
        forkSourceJob?.cancel()
        // The last keystrokes may still be inside the debounce window.
        draftWriter?.flush()
        draftWriteScope.cancel()
        super.onCleared()
    }

    /** Pending prompt presence tells approval and question waits apart. */
    private data class LiveNotificationInput(
        val state: AidenStreamState?,
        val responseText: String,
        val timeline: AidenGenerationTimeline?,
        val pendingApprovalId: String?,
        val pendingQuestion: AidenPendingQuestion?
    )

    private fun publishLiveNotification(input: LiveNotificationInput) {
        val state = input.state
        val responseText = input.responseText
        if (state == null || instanceId.isEmpty()) return
        val activeStep = input.timeline?.steps?.lastOrNull { it.isActive }
        val status = when {
            state == AidenStreamState.WAITING_FOR_APPROVAL -> AgentRunBlockingStatus.status(
                hasPendingApproval = input.pendingApprovalId != null,
                hasPendingQuestion = input.pendingQuestion != null
            )
            state == AidenStreamState.DONE -> AgentRunActivityStatus.COMPLETE
            state == AidenStreamState.ERROR || state == AidenStreamState.INTERRUPTED -> AgentRunActivityStatus.FAILED
            state == AidenStreamState.CANCELLED -> AgentRunActivityStatus.CANCELLED
            responseText.isNotBlank() -> AgentRunActivityStatus.RESPONDING
            activeStep?.kind == AidenAgentStep.Kind.TOOL -> AgentRunActivityStatus.USING_TOOL
            state == AidenStreamState.QUEUED -> AgentRunActivityStatus.STARTING
            else -> AgentRunActivityStatus.THINKING
        }
        when (AidenQuietOpenChat.decision(status, isChatForegrounded)) {
            AidenQuietOpenChat.Decision.SUPPRESS,
            AidenQuietOpenChat.Decision.DISMISS -> {
                liveNotificationManager?.dismissNotification(chatId)
                return
            }
            AidenQuietOpenChat.Decision.POST -> Unit
        }
        val blockingLine = AgentRunBlockingStatus.activityLine(status)
        val activity = when {
            blockingLine != null -> blockingLine
            activeStep?.label?.isNotBlank() == true -> activeStep.label
            activeStep?.toolName?.isNotBlank() == true -> activeStep.toolName
            responseText.isNotBlank() -> "Writing a response"
            else -> status.title
        }
        val phoneStreamId = activeStreamId
        liveNotificationManager?.showAgentProgressNotification(
            instanceId = instanceId,
            sessionId = chatId,
            sessionTitle = _chat.value?.title.orEmpty(),
            status = status,
            currentActivity = activity,
            responseExcerpt = responseText,
            runId = phoneStreamId ?: foreignRunId,
            approvalId = if (phoneStreamId != null) input.pendingApprovalId else null,
            questionId = aidenSingleQuestionQuickReplyId(phoneStreamId, input.pendingQuestion)
        )
    }

    /**
     * Quotes [selection] into the composer draft for a follow-up question.
     * Returns false when the chat is read-only or the selection is blank.
     */
    fun askAbout(selection: String): Boolean {
        if (isReadOnlyPresentation) return false
        val next = AidenSelectionQuote.draft(selection, _draft.value) ?: return false
        updateDraft(next)
        return true
    }

    /**
     * The Mac announced `chat-visual-viewer-v1` (revision 35), so a tapped visual
     * snapshot opens the interactive viewer instead of the image viewer.
     */
    val canOpenInteractiveVisuals: Boolean
        get() = instanceId.isNotEmpty() && AidenVisualViewerGate.isAvailable(
            coordinator.serverInfo.value?.features,
            coordinator.installationStore.activeInstallation
                ?.takeIf { it.instanceId == instanceId && it.deviceId == deviceId }
                ?.serverFeatures
        )

    /** Saved viewer documents; the coordinator purges them with any pairing. */
    val visualDocumentCache: sbtbiswas.AidenOnTheGo.persistence.AidenVisualDocumentCache
        get() = coordinator.visualDocumentCache

    /** Names the Mac's pairing and build for `AidenLiveVisualHostMemory`. */
    val liveVisualHostKey: String
        get() = "$visualDocumentHostIdentity\u001f${coordinator.serverInfo.value?.appVersion.orEmpty()}"

    /** Names this pairing in visual document cache keys. */
    val visualDocumentHostIdentity: String
        get() = "$instanceId\u001f$deviceId"

    /** The viewer page for [visualId] from the bound Mac (revision 35). */
    suspend fun visualDocument(
        visualId: String,
        scheme: AidenVisualDocumentScheme,
        theme: String
    ): String {
        val client = activeClient() ?: throw AidenRemoteClientException.Disconnected()
        val html = try {
            client.visualDocument(chatId, visualId, scheme, theme)
        } catch (error: AidenRemoteClientException.Server) {
            // A revoked credential removes the pairing, and with it every saved document.
            if (error.isCredentialRevoked && activeClient() === client &&
                coordinator.installationStore.activeInstallation?.instanceId == instanceId) {
                coordinator.removeInstallation(instanceId)
            }
            throw error
        }
        if (activeClient() !== client) throw AidenRemoteClientException.Disconnected()
        return html
    }

    /**
     * The Mac announced `chat-browser-recordings-v1` (revision 46), so a browser
     * recording's Play reads the video from it. Without it the card says to watch
     * the recording on the Mac.
     */
    val canPlayBrowserRecordings: Boolean
        get() = instanceId.isNotEmpty() && AidenBrowserRecordingGate.isAvailable(
            coordinator.serverInfo.value?.features,
            coordinator.installationStore.activeInstallation
                ?.takeIf { it.instanceId == instanceId && it.deviceId == deviceId }
                ?.serverFeatures
        )

    /**
     * Reads [recording] from the bound Mac into a file owned by this Play.
     * Other downloads and players keep their files until they close. A 404
     * means the Mac no longer has it.
     */
    suspend fun browserRecording(recording: AidenBrowserRecordingRecap): AidenBrowserRecordingLoad {
        val client = activeClient() ?: return AidenBrowserRecordingLoad.Failed
        return try {
            val saved = client.browserRecording(chatId, recording.id, coordinator.browserRecordingDir)
            if (activeClient() === client) {
                AidenBrowserRecordingLoad.Ready(saved)
            } else {
                // The pairing changed while the video downloaded: it is not this chat's to show.
                withContext(NonCancellable + ioDispatcher) { saved.file.delete() }
                AidenBrowserRecordingLoad.Failed
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: AidenRemoteClientException.Server) {
            if (error.statusCode == 404) AidenBrowserRecordingLoad.Missing else AidenBrowserRecordingLoad.Failed
        } catch (_: Exception) {
            AidenBrowserRecordingLoad.Failed
        }
    }

    /** The player closed: its video leaves the cache. */
    @OptIn(kotlinx.coroutines.DelicateCoroutinesApi::class)
    fun releaseBrowserRecording(recording: AidenBrowserRecordingFile) {
        // onDispose can follow ViewModel clearing. This finite, non-suspending
        // cleanup must start even when that scope has already been cancelled.
        viewModelScope.launch(ioDispatcher, start = CoroutineStart.ATOMIC) { recording.file.delete() }
    }

    /**
     * Appends a follow-up a visual asked for, after the user confirmed it, to the
     * composer draft. It is never sent from here. Returns false when the chat is
     * read-only or the text is blank.
     */
    fun addVisualPrompt(text: String): Boolean {
        if (isReadOnlyPresentation) return false
        val next = AidenVisualPromptDraft.appended(_draft.value, text) ?: return false
        updateDraft(next)
        return true
    }

    fun updateDraft(text: String) {
        _draft.value = text
        draftWriter?.schedule(text)
        prefetchComposerSuggestionData()
    }

    /** Persists a debounced draft now, off the main thread (screen paused). */
    fun flushDraft() {
        val writer = draftWriter ?: return
        if (writer.hasPendingWrite) draftWriteScope.launch { writer.flush() }
    }

    fun selectModel(modelId: String) {
        val currentChat = _chat.value
        if (currentChat != null && currentChat.isBotChat) return
        _selectedModelId.value = modelId
        val catalog = _catalog.value
        val provider = catalog?.providers?.firstOrNull { it.id == _selectedProviderId.value }
        val model = provider?.models?.firstOrNull { it.id == modelId }
        _selectedThinkingLevel.value = model?.effectiveThinkingLevel
        rememberExplicitModelSelection()
    }

    /**
     * Composer picker or Agent Slider choice. With [exactLevel] (the slider), an explicit
     * `null` level means "no level" and is kept, not replaced by the model's default;
     * [sliderStopId] remembers which stop the pick came from.
     */
    fun selectModel(
        providerId: String,
        modelId: String,
        thinkingLevel: String?,
        exactLevel: Boolean = false,
        sliderStopId: String? = null,
        persistPreference: Boolean = true
    ) {
        val currentChat = _chat.value
        if (currentChat != null && currentChat.isBotChat) return
        val model = _catalog.value?.providers?.firstOrNull { it.id == providerId }
            ?.models?.firstOrNull { it.id == modelId }
        _selectedProviderId.value = providerId
        _selectedModelId.value = modelId
        _selectedThinkingLevel.value = if (exactLevel) thinkingLevel else thinkingLevel ?: model?.effectiveThinkingLevel
        if (persistPreference) {
            rememberExplicitModelSelection(sliderStopId = sliderStopId)
        } else {
            hasExplicitModelSelection = true
            hasUnsentModelPick = true
        }
    }

    /**
     * An explicit composer choice stays with this chat and stops it from being
     * re-seeded by the remembered value on catalog refreshes. It always joins
     * the picker's Recent list. In a new chat (no messages yet) it becomes this
     * paired Mac's remembered default for later Workspace chats; in an existing
     * chat it is kept for that chat alone until its next send, so reopening the
     * chat still shows it and the model other chats start with never changes.
     */
    private fun rememberExplicitModelSelection(sliderStopId: String? = null) {
        hasExplicitModelSelection = true
        hasUnsentModelPick = true
        if (instanceId.isEmpty()) return
        val currentChat = _chat.value
        val selection = AidenChatModelSelection(
            providerId = _selectedProviderId.value,
            modelId = _selectedModelId.value,
            thinkingLevel = _selectedThinkingLevel.value
        )
        val newChat = currentChat == null || currentChat.messages.isEmpty()
        modelPreferenceStore.remember(instanceId, selection, asDefault = newChat, sliderStopId = sliderStopId)
        if (!newChat) modelPreferenceStore.rememberChat(instanceId, chatId, selection, sliderStopId = sliderStopId)
    }

    fun loadChat() {
        if (_isStarting.value) return
        val generation = transcriptGeneration
        val client = activeClient() ?: return
        transcriptClient = client
        // Published before the launch so a chat with nothing saved shows its transcript
        // placeholders on the first frame rather than a blank screen.
        _isLoading.value = true
        viewModelScope.launch {
            try {
                val writeToken = chatCache.reserveChatWrite()
                val latest = fetchLatestTranscript(client)
                if (generation != transcriptGeneration || _isStarting.value || activeClient() !== client) return@launch
                // An uncached chat was unknown when the detail came to the
                // foreground, so run observation could not be admitted then.
                if (acceptLatestTranscript(latest, writeToken)) retryForeignRunObservation()
            } catch (e: Exception) {
                if (e !is CancellationException && generation == transcriptGeneration && !_isStarting.value && activeClient() === client) {
                    _presentedError.value = e.localizedMessage
                }
            } finally {
                _isLoading.value = false
            }
        }
    }

    fun loadCatalog() {
        val client = activeClient() ?: return
        viewModelScope.launch {
            try {
                val catalog = client.modelCatalog()
                _catalog.value = catalog
                resolveModelSelection()
            } catch (_: Exception) {}
        }
    }

    private fun resolveModelSelection() {
        val currentChat = _chat.value ?: return
        val sliderActive = agentSliderActive
        // If the slider came or went after resolution, the model menu's derived level is not a
        // choice: resolve afresh so the chat lands on the slider's exact terms (or the menu's).
        if (_catalog.value != null && resolvedWithAgentSlider != null &&
            resolvedWithAgentSlider != sliderActive && !hasExplicitModelSelection
        ) {
            _selectedProviderId.value = null
            _selectedModelId.value = null
            _selectedThinkingLevel.value = null
        }
        // An unsent pick made in this chat before it was last closed wins
        // like a pick made now.
        if (!hasExplicitModelSelection && instanceId.isNotEmpty() && !currentChat.isBotChat &&
            currentChat.messages.isNotEmpty()
        ) {
            modelPreferenceStore.chatSelection(instanceId, chatId)?.let { pick ->
                _selectedProviderId.value = pick.providerId
                _selectedModelId.value = pick.modelId
                _selectedThinkingLevel.value = pick.thinkingLevel
                hasExplicitModelSelection = true
                hasUnsentModelPick = true
            }
        }
        val selection = AidenAgentSliderResolver.resolvedSelection(
            chat = currentChat,
            catalog = _catalog.value,
            selectedProviderId = _selectedProviderId.value,
            selectedModelId = _selectedModelId.value,
            selectedThinkingLevel = _selectedThinkingLevel.value,
            remembered = if (hasExplicitModelSelection || instanceId.isEmpty()) null
            else modelPreferenceStore.selection(instanceId),
            hasExplicitSelection = hasExplicitModelSelection,
            exactLevels = sliderActive
        )
        resolvedWithAgentSlider = sliderActive
        _selectedProviderId.value = selection.providerId
        _selectedModelId.value = selection.modelId
        _selectedThinkingLevel.value = selection.thinkingLevel
    }

    private fun resumeActiveStreamIfNeeded() {
        val currentInstanceId = instanceId
        if (currentInstanceId.isEmpty()) return
        val activeStream = chatCache.loadActiveStream(currentInstanceId, chatId) ?: return
        if (activeStream.deviceId != deviceId) {
            chatCache.removeActiveStream(currentInstanceId, chatId, ifStreamId = activeStream.streamId)
            return
        }
        // The cached cursor has no matching durable partial buffers. Reconstruct
        // the cold view from the journal; warm reconnects retain their local cursor.
        startStreaming(activeStream.copy(lastSequence = 0))
    }

    private fun cancelRateLimitedSendRetry() {
        rateLimitedSendRetryJob?.cancel()
        rateLimitedSendRetryJob = null
        _isWaitingToRetryRateLimitedSend.value = false
        _isPendingSendRefusedBecauseBusy.value = false
    }

    /**
     * The Mac refused [attempt] with a retryable 429 before running it, and settled its
     * Idempotency-Key as rejected, so that key cannot be sent again. The same request is
     * saved again under a fresh key and sent once the server's delay has passed. Returns `false`
     * when the fresh attempt could not be saved, leaving the failure terminal.
     */
    private suspend fun scheduleRateLimitedSendRetry(
        attempt: AidenChatDraftStore.PendingSend,
        error: AidenRemoteClientException.Server,
        session: AidenChatDraftStore.Session
    ): Boolean {
        turnAttempts.reset()
        val fresh = attempt.copy(key = turnAttempts.key(attempt.request).toString(), createdAtMillis = System.currentTimeMillis())
        try {
            withContext(ioDispatcher) {
                draftStore.settlePendingSend(attempt.key, session)
                draftStore.savePendingSend(fresh, session)
            }
        } catch (saveError: Exception) {
            if (saveError is CancellationException) throw saveError
            turnAttempts.reset()
            return false
        }
        _pendingSend.value = fresh
        if (rateLimitedSendRetries >= MAX_RATE_LIMITED_SEND_RETRIES) {
            _isPendingSendRefusedBecauseBusy.value = true
            return true
        }
        val delayMillis = error.retryAfterSeconds?.let { it * 1_000L }
            ?: AidenTerminalReconciliation.retryDelayMilliseconds(rateLimitedSendRetries)
        rateLimitedSendRetries++
        rateLimitedSendRetryJob?.cancel()
        _isWaitingToRetryRateLimitedSend.value = true
        val wait = rateLimitedSendRetryDelay
        rateLimitedSendRetryJob = viewModelScope.launch {
            wait(delayMillis)
            if (_pendingSend.value?.key != fresh.key) return@launch
            rateLimitedSendRetryJob = null
            _isWaitingToRetryRateLimitedSend.value = false
            startSend(retry = true, automatic = true)
        }
        return true
    }

    fun send(retry: Boolean = false) = startSend(retry, automatic = false)

    private fun startSend(retry: Boolean, automatic: Boolean) {
        if (!automatic) {
            // A person's own send or Retry replaces a scheduled resend.
            cancelRateLimitedSendRetry()
            rateLimitedSendRetries = 0
        }
        if (retry && _pendingSend.value?.inputMode != null) { submitRunInput(_pendingSend.value!!.inputMode!!, retry = true); return }
        if (if (retry) !canRetrySend else !canSend) return
        val retryAttempt = if (retry) _pendingSend.value else null
        val client = activeClient() ?: return
        val currentChat = _chat.value ?: return

        // The chat stopped qualifying while the chip was on: keep the message rather than send it
        // to the main checkout.
        if (retryAttempt == null && _startsInNewWorktree.value && !offersNewWorktree) {
            _startsInNewWorktree.value = false
            _presentedError.value = AidenNewWorktreeCopy.NO_LONGER_OFFERED
            return
        }

        val text = retryAttempt?.request?.text ?: _draft.value.trim()
        val submittedAttachments = retryAttempt?.attachments ?: _pendingAttachments.value
        val turnModel = AidenChatModelAuthority.turnSelection(
            chat = currentChat,
            selectedProviderId = _selectedProviderId.value,
            selectedModelId = _selectedModelId.value,
            selectedThinkingLevel = _selectedThinkingLevel.value
        )
        // A pick made here asks the Mac to keep the level as the chat's own, and so does a new
        // chat's first send: the Mac stores no level when it creates a chat otherwise. With the
        // Agent Slider granted and offered, that request carries saveSelection (iOS parity).
        val keepsSelection = !currentChat.isBotChat && (hasUnsentModelPick || currentChat.messages.isEmpty())
        val savesSelection = agentSliderActive && keepsSelection
        val request = retryAttempt?.request ?: AidenTurnRequestBuilder.make(
            text = text,
            providerId = turnModel.providerId,
            modelId = turnModel.modelId,
            thinkingLevel = turnModel.thinkingLevel,
            attachments = submittedAttachments,
            skill = _selectedSkill.value,
            saveSelection = savesSelection
        )

        val makesWorktree = retryAttempt == null && _startsInNewWorktree.value && offersNewWorktree
        val previousUpdatedAt = currentChat.updatedAt
        val optimisticId = "local-${UUID.randomUUID().toString().lowercase()}"
        val now = Instant.now()
        val optimisticMessage = AidenChatMessage(
            id = optimisticId,
            role = AidenChatRole.USER,
            text = text,
            attachments = submittedAttachments.map {
                AidenMessageAttachment(
                    id = it.id,
                    name = it.name,
                    mimeType = it.mimeType,
                    kind = it.kind,
                    size = it.size
                )
            },
            createdAt = now
        )

        transcriptGeneration++
        titleRefreshJob?.cancel()
        titleRefreshJob = null
        cancelVisualSnapshotRefresh()
        _isStarting.value = true
        _presentedError.value = null
        _continueInNewChatOffer.value = null
        if (retryAttempt == null || _draft.value == text) _draft.value = ""
        val clearStoredDraft = if (_draft.value.isEmpty()) draftWriter?.reserveWrite("") else null
        _pendingAttachments.value = if (retryAttempt == null) emptyList() else _pendingAttachments.value.filter { attachment -> submittedAttachments.none { it.id == attachment.id } }
        val submittedIds = submittedAttachments.mapTo(HashSet()) { it.id }
        _attachmentUploadStates.update { states -> states.filterKeys { it !in submittedIds } }

        val updatedMessages = currentChat.messages + optimisticMessage
        val updatedChat = currentChat.copy(messages = updatedMessages, updatedAt = now)
        _chat.value = updatedChat
        _streamState.value = AidenStreamState.QUEUED

        val attempt = retryAttempt ?: AidenChatDraftStore.PendingSend(deviceId, request, turnAttempts.key(request).toString(), System.currentTimeMillis(), submittedAttachments)
        val idempotencyKey = UUID.fromString(attempt.key)
        val requestToken = chatCache.reserveChatWrite()
        val pairingCreatedAt = pairingCreatedAt()

        // The chat as sent: in the new worktree's workspace once the Mac has moved it.
        var sentChat = updatedChat
        viewModelScope.launch {
            try {
                if (makesWorktree) {
                    // Revision 53: the Mac makes the worktree and moves this empty chat into it
                    // before the message is sent there.
                    val key = worktreeAttempt?.takeIf { it.first == text }?.second ?: UUID.randomUUID()
                    worktreeAttempt = text to key
                    // Its own job, so Cancel stops only the wait and a refusal stays this send's.
                    val setup = viewModelScope.async {
                        client.moveChatToNewWorktree(chatId, currentChat.revision, text, key)
                    }
                    worktreeSetupCanceled = false
                    worktreeSetup = setup
                    _isSettingUpWorktree.value = true
                    val moved = try {
                        setup.await()
                    } catch (cancelled: CancellationException) {
                        if (setup.isCancelled && isActive) throw AidenNewWorktreeCanceled() else throw cancelled
                    } catch (e: Exception) {
                        if (AidenNewWorktreeRetry.spendsKey(e)) worktreeAttempt = null
                        throw e
                    } finally {
                        _isSettingUpWorktree.value = false
                        worktreeSetup = null
                    }
                    // Cancel can land after the answer arrived but before this resumed: cancelling
                    // a finished job does nothing, so the choice is read from the flag.
                    val canceledAsItArrived = worktreeSetupCanceled
                    if (activeClient() !== client) throw AidenNewWorktreeCanceled()
                    _chat.value = _chat.value?.copy(workspaceId = moved.chat.workspaceId, revision = moved.chat.revision)
                    sentChat = sentChat.copy(workspaceId = moved.chat.workspaceId, revision = moved.chat.revision)
                    _startsInNewWorktree.value = false
                    worktreeAttempt = null
                    coordinator.refreshWorkspaces()
                    // Canceled as the worktree arrived: the chat stays there, unsent (as on iOS).
                    if (canceledAsItArrived) throw AidenNewWorktreeCanceled()
                }
                val session = draftSession ?: error("The chat draft is not ready.")
                withContext(ioDispatcher) { draftStore.savePendingSend(attempt, session) }
                _pendingSend.value = attempt
                _isPendingSendRefusedBecauseBusy.value = false
                // Clear the stored draft before the turn can reach the server.
                clearStoredDraft?.let { withContext(ioDispatcher) { it() } }
                check(attempt.canRetry() && activeClient() === client) { "The saved request is no longer safe to retry. Check the conversation on your desktop." }
                val response = client.startTurn(chatId, request, idempotencyKey)
                // The Mac now holds this pick as the chat's own model.
                val sentSelection = AidenChatModelSelection(request.providerId, request.modelId, request.thinkingLevel)
                if (!currentChat.isBotChat && instanceId.isNotEmpty()) {
                    withContext(ioDispatcher) {
                        modelPreferenceStore.forgetChat(instanceId, chatId, matching = sentSelection)
                    }
                }
                if (!currentChat.isBotChat &&
                    AidenChatModelSelection(_selectedProviderId.value, _selectedModelId.value, _selectedThinkingLevel.value) == sentSelection
                ) {
                    hasUnsentModelPick = false
                }
                lastLocalTurnId = response.turnId
                val stream = AidenChatCache.ActiveStream(
                    deviceId = deviceId,
                    streamId = response.streamId,
                    turnId = response.turnId,
                    lastSequence = 0
                )

                val retainedInstallation = pairingCreatedAt?.let(::isPairingRetained) == true
                if (!retainedInstallation) {
                    _chat.value = withContext(ioDispatcher) { chatCache.admittedChat(instanceId, chatId) }
                    _streamState.value = null
                    return@launch
                }
                withContext(ioDispatcher) { draftStore.settlePendingSend(attempt.key, session) }
                val candidate = sentChat.copy(messages = sentChat.messages.filter { it.id != optimisticId })
                val accepted = withContext(ioDispatcher) {
                    chatCache.acceptTurnReceipt(candidate, response.message, stream, instanceId, requestToken)
                }
                if (activeClient() !== client) {
                    _chat.value = withContext(ioDispatcher) { chatCache.admittedChat(instanceId, chatId) }
                    _streamState.value = null
                    return@launch
                }
                if (accepted == null || !chatCache.isChatWriteRetained(instanceId, chatId, requestToken)) {
                    _chat.value = withContext(ioDispatcher) { chatCache.admittedChat(instanceId, chatId) }
                    _streamState.value = null
                    return@launch
                }
                _pendingSend.value = null
                _isPendingSendRefusedBecauseBusy.value = false
                turnAttempts.reset()
                rateLimitedSendRetries = 0
                if (retryAttempt == null) _selectedSkill.value = null
                if (retryAttempt != null && (_draft.value == text || _draft.value.startsWith(text + "\n\n"))) consumeRunInputDraft(text)
                _chat.value = accepted.chat

                liveTranscript.reset()
                _tools.value = emptyList()
                _activityTimeline.value = null
                _pendingApproval.value = null
                _pendingQuestion.value = null
                _streamState.value = if (accepted.stream == null) null else AidenStreamState.QUEUED

                accepted.stream?.let { startStreaming(it) }
            } catch (e: Exception) {
                if (e !is CancellationException) {
                    val fallbackMessages = _chat.value?.messages?.filter { it.id != optimisticId } ?: emptyList()
                    _chat.value = _chat.value?.copy(messages = fallbackMessages, updatedAt = previousUpdatedAt)
                    updateDraft(AidenDraftSendReconciliation.failedDraft(text, _draft.value))
                    draftWriter?.let { writer -> withContext(ioDispatcher) { writer.flush() } }
                    _pendingAttachments.value = AidenDraftSendReconciliation.failedAttachments(submittedAttachments, _pendingAttachments.value)
                    _streamState.value = null
                    val session = draftSession
                    if (e is AidenRemoteClientException.Server && e.isRetryableRateLimit && session != null &&
                        scheduleRateLimitedSendRetry(attempt, e, session)) {
                        // The Mac was only busy: keep the send and try it again.
                    } else {
                        if (e is AidenRemoteClientException.Server && e.isDecodedEnvelope && AidenDraftSendReconciliation.refusalSettlesSend(e.statusCode, e.body.code)) {
                            session?.let { withContext(ioDispatcher) { draftStore.settlePendingSend(attempt.key, it) } }
                            _pendingSend.value = null
                            _isPendingSendRefusedBecauseBusy.value = false
                            turnAttempts.reset()
                            rateLimitedSendRetries = 0
                            _continueInNewChatOffer.value = AidenContinueInNewChat.offer(e, _chat.value)
                        }
                        if (_pendingSend.value == null && e !is AidenNewWorktreeCanceled) _presentedError.value = e.localizedMessage
                    }
                }
            } finally {
                _isStarting.value = false
                transcriptGeneration++
                if (activeClient() === client && _chat.value?.isTitlePending == true) schedulePendingTitleRefresh()
            }
        }
    }

    private fun stagingSnapshot(): List<AidenStagingAttachment> =
        synchronized(stagingLock) {
            stagingRecords.values.map { AidenStagingAttachment(it.id, it.name, it.isImage) }
        }

    private fun publishStagingList() {
        _stagingAttachments.value = stagingSnapshot()
    }

    private fun addStagingRecord(
        name: String,
        isImage: Boolean,
        prepare: suspend () -> AidenAttachmentUpload?
    ): AidenStagingRecord {
        val record = AidenStagingRecord("staging-${UUID.randomUUID()}", name, isImage, prepare)
        synchronized(stagingLock) { stagingRecords[record.id] = record }
        publishStagingList()
        _attachmentUploadStates.update { it + (record.id to AidenAttachmentUploadState.Queued) }
        return record
    }

    private fun isStagingPresent(id: String): Boolean =
        synchronized(stagingLock) { stagingRecords.containsKey(id) }

    private fun setStagingState(id: String, state: AidenAttachmentUploadState) {
        synchronized(stagingLock) {
            val record = stagingRecords[id] ?: return
            record.state = state
        }
        _attachmentUploadStates.update { it + (id to state) }
    }

    private fun updateStagingUploadFraction(id: String, fraction: Float) {
        val clamped = if (fraction.isNaN()) 0f else fraction.coerceIn(0f, 1f)
        val percent = (clamped * 100f).toInt()
        var next: AidenAttachmentUploadState? = null
        synchronized(stagingLock) {
            val record = stagingRecords[id] ?: return
            val current = record.state
            if (current is AidenAttachmentUploadState.Uploading && current.percent >= percent) return
            next = AidenAttachmentUploadState.Uploading(clamped).also { record.state = it }
        }
        next?.let { state -> _attachmentUploadStates.update { it + (id to state) } }
    }

    private fun finishStagingFailure(id: String, retain: Boolean) {
        if (!retain) {
            removeStagingRecord(id)
            return
        }
        val failed = AidenAttachmentUploadState.Failed()
        val exists = synchronized(stagingLock) {
            val record = stagingRecords[id]
            if (record != null) {
                record.state = failed
                true
            } else {
                false
            }
        }
        if (exists) _attachmentUploadStates.update { it + (id to failed) }
    }

    private fun removeStagingRecord(id: String, readyReferenceId: String? = null) {
        synchronized(stagingLock) { stagingRecords.remove(id) }
        publishStagingList()
        _attachmentUploadStates.update { states ->
            val without = states - id
            if (readyReferenceId != null) without + (readyReferenceId to AidenAttachmentUploadState.Ready) else without
        }
    }

    private fun promoteStagingRecord(record: AidenStagingRecord, reference: AidenAttachmentReference) {
        val removed = synchronized(stagingLock) {
            record.state = AidenAttachmentUploadState.Ready
            stagingRecords.remove(record.id) != null
        }
        if (!removed) return
        publishStagingList()
        _pendingAttachments.update { it + reference }
        _attachmentUploadStates.update { states ->
            (states - record.id) + (reference.id to AidenAttachmentUploadState.Ready)
        }
    }

    // Enter from Main before dispatching any selected URI work. The count includes queued
    // batches, so cancellation of one owner cannot release another owner's Send gate.
    suspend fun <T> prepareAndUpload(items: List<T>, prepare: suspend (T) -> AidenAttachmentUpload?) {
        stageAndUpload(
            items = items,
            describe = { AidenStagingAttachmentDraft(name = "Attachment", isImage = false) },
            retainFailures = false,
            prepare = prepare
        )
    }

    /**
     * Stages each item as a composer card at once, then prepares and uploads it in order,
     * updating its per-item progress and keeping a failed card retryable.
     */
    suspend fun <T> prepareAndUpload(
        items: List<T>,
        describe: (T) -> AidenStagingAttachmentDraft,
        prepare: suspend (T) -> AidenAttachmentUpload?
    ) {
        stageAndUpload(items, describe, retainFailures = true, prepare = prepare)
    }

    private suspend fun <T> stageAndUpload(
        items: List<T>,
        describe: (T) -> AidenStagingAttachmentDraft,
        retainFailures: Boolean,
        prepare: suspend (T) -> AidenAttachmentUpload?
    ) {
        val client = activeClient() ?: return
        _preparingAttachmentBatches.value++
        val batchJob = coroutineContext[Job]
        batchJob?.let { attachmentBatchJobs += it }
        val staged = mutableListOf<AidenStagingRecord>()
        var ran = false
        var completed = false
        try {
            val stagingCount = synchronized(stagingLock) { stagingRecords.size }
            val capacity = (10 - _pendingAttachments.value.size - stagingCount).coerceAtLeast(0)
            val accepted = items.take(capacity)
            val pairs = accepted.map { item ->
                val draft = describe(item)
                val record = addStagingRecord(draft.name, draft.isImage) { prepare(item) }
                staged += record
                record to item
            }
            preparationMutex.withLock {
                ran = true
                for ((index, pair) in pairs.withIndex()) {
                    val (record, item) = pair
                    coroutineContext.ensureActive()
                    if (record.cancelled || !isStagingPresent(record.id)) continue
                    if (activeClient() !== client) return
                    setStagingState(record.id, AidenAttachmentUploadState.Preparing)
                    try {
                        val upload = AidenAttachmentPreparation.onWorker { prepare(item) }
                        if (upload == null) {
                            finishStagingFailure(record.id, retain = retainFailures)
                            continue
                        }
                        record.upload = upload
                        coroutineContext.ensureActive()
                        if (activeClient() !== client) return
                        if (record.cancelled || !isStagingPresent(record.id)) continue
                        attachmentBatch = index to pairs.size
                        try {
                            uploadInternal(listOf(upload), stagingId = record.id, retainStagingFailure = retainFailures)
                        } finally {
                            attachmentBatch = null
                        }
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        finishStagingFailure(record.id, retain = retainFailures)
                    }
                }
            }
            completed = true
        } finally {
            batchJob?.let { attachmentBatchJobs -= it }
            if (!completed) {
                staged.forEach { record -> if (isStagingPresent(record.id)) removeStagingRecord(record.id) }
            }
            // A batch still waiting its turn leaves the running batch's bar alone.
            if (ran) _uploadProgress.value = null
            _preparingAttachmentBatches.value--
        }
    }

    /**
     * Stop on the progress bar: the upload in flight and any batch waiting its turn are dropped;
     * what already reached the Mac stays.
     */
    fun cancelUploads() {
        val jobs = attachmentBatchJobs.toList()
        val staged = synchronized(stagingLock) {
            val records = stagingRecords.values.toList()
            records.forEach { record ->
                record.cancelled = true
                record.job?.cancel()
            }
            stagingRecords.clear()
            records
        }
        if (staged.isNotEmpty()) {
            publishStagingList()
            val ids = staged.map { it.id }.toSet()
            _attachmentUploadStates.update { states -> states.filterKeys { it !in ids } }
        }
        jobs.forEach { it.cancel() }
    }

    /** Retries one failed staging attachment, from preparation or upload depending where it stopped. */
    fun retryAttachmentUpload(attachmentId: String) {
        val record = synchronized(stagingLock) {
            stagingRecords[attachmentId]?.takeIf { it.state is AidenAttachmentUploadState.Failed }
        } ?: return
        if (isReadOnlyPresentation || !isConnected || record.cancelled) return
        setStagingState(record.id, AidenAttachmentUploadState.Queued)
        val job = viewModelScope.launch {
            val ownJob = coroutineContext[Job]
            ownJob?.let { attachmentBatchJobs += it }
            _preparingAttachmentBatches.value++
            var completed = false
            try {
                preparationMutex.withLock {
                    coroutineContext.ensureActive()
                    if (record.cancelled || !isStagingPresent(record.id)) return@withLock
                    if (activeClient() == null) {
                        finishStagingFailure(record.id, retain = true)
                        completed = true
                        return@withLock
                    }
                    setStagingState(record.id, AidenAttachmentUploadState.Preparing)
                    val upload = record.upload ?: try {
                        AidenAttachmentPreparation.onWorker { record.prepare() }
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        null
                    }
                    if (upload == null) {
                        finishStagingFailure(record.id, retain = true)
                        completed = true
                        return@withLock
                    }
                    record.upload = upload
                    coroutineContext.ensureActive()
                    if (record.cancelled || !isStagingPresent(record.id)) {
                        completed = true
                        return@withLock
                    }
                    uploadInternal(listOf(upload), stagingId = record.id, retainStagingFailure = true)
                    completed = true
                }
            } catch (cancelled: CancellationException) {
                if (isStagingPresent(record.id)) removeStagingRecord(record.id)
                throw cancelled
            } finally {
                ownJob?.let { attachmentBatchJobs -= it }
                if (!completed && isStagingPresent(record.id)) finishStagingFailure(record.id, retain = true)
                _preparingAttachmentBatches.value--
            }
        }
        synchronized(stagingLock) { record.job = job }
    }

    suspend fun upload(uploads: List<AidenAttachmentUpload>): Int =
        uploadInternal(uploads, stagingId = null, retainStagingFailure = false)

    private suspend fun uploadInternal(
        uploads: List<AidenAttachmentUpload>,
        stagingId: String?,
        retainStagingFailure: Boolean
    ): Int {
        if (isReadOnlyPresentation || !isConnected || _isUploadingAttachment.value ||
            (_streamState.value != null && !_streamState.value!!.isTerminal) ||
            _pendingAttachments.value.size >= 10
        ) {
            stagingId?.let { finishStagingFailure(it, retainStagingFailure) }
            return uploads.size
        }
        val client = activeClient()
        if (client == null) {
            stagingId?.let { finishStagingFailure(it, retainStagingFailure) }
            return uploads.size
        }
        _isUploadingAttachment.value = true
        _presentedError.value = null
        var failedCount = 0

        // Revision 50: a Mac that granted `attachments:raw` takes a picture as its own bytes.
        val rawImages = coordinator.serverInfo.value?.supportsRawUploads == true
        val batch = uploads.take(10 - _pendingAttachments.value.size)
        try {
            for ((offset, upload) in batch.withIndex()) {
                try {
                    val rawImageBytes = if (upload is AidenAttachmentUpload.Image) {
                        withContext(kotlinx.coroutines.Dispatchers.IO) { Base64.getDecoder().decode(upload.data) }
                    } else null
                    if (activeClient() !== client) {
                        stagingId?.let { finishStagingFailure(it, retainStagingFailure) }
                        return uploads.size
                    }
                    val (index, count) = attachmentBatch ?: (offset to batch.size)
                    stagingId?.let { setStagingState(it, AidenAttachmentUploadState.Uploading(0f)) }
                    val started = AidenUploadProgress(index, count, 0f)
                    _uploadProgress.value = started
                    val reference = client.uploadAttachment(chatId, upload, rawImages) { fraction ->
                        // A late report from an earlier upload never moves the bar back.
                        _uploadProgress.update { current ->
                            if (current?.index == index && current.count == count) current.advancedTo(fraction) ?: current else current
                        }
                        stagingId?.let { updateStagingUploadFraction(it, fraction) }
                    }
                    if (!coroutineContext.isActive) {
                        // Stopped after the Mac staged it: take it off the Mac again, so it does
                        // not count against the chat's upload limit until it expires.
                        if (reference.isValid()) {
                            viewModelScope.launch {
                                try { client.removeAttachment(chatId, reference.id) } catch (_: Exception) {}
                            }
                        }
                        coroutineContext.ensureActive()
                    }
                    if (activeClient() !== client) {
                        stagingId?.let { finishStagingFailure(it, retainStagingFailure) }
                        return uploads.size
                    }
                    if (!reference.isValid()) {
                        failedCount++
                        stagingId?.let { finishStagingFailure(it, retainStagingFailure) }
                        continue
                    }
                    if (stagingId != null) {
                        val record = synchronized(stagingLock) { stagingRecords[stagingId] }
                        if (record == null || record.cancelled) {
                            viewModelScope.launch {
                                try { client.removeAttachment(chatId, reference.id) } catch (_: Exception) {}
                            }
                            continue
                        }
                        promoteStagingRecord(record, reference)
                    } else {
                        _pendingAttachments.value = _pendingAttachments.value + reference
                    }

                    if (upload is AidenAttachmentUpload.Image && instanceId.isNotEmpty() && deviceId.isNotEmpty()) {
                        val attachment = AidenMessageAttachment(
                            id = reference.id,
                            name = reference.name,
                            mimeType = upload.mimeType,
                            kind = AidenAttachmentKind.IMAGE,
                            size = reference.size
                        )
                        try {
                            chatCache.saveAttachmentImage(requireNotNull(rawImageBytes), instanceId, deviceId, chatId, attachment)
                        } catch (cancelled: CancellationException) {
                            throw cancelled
                        } catch (_: Exception) {}
                    }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    failedCount++
                    stagingId?.let { finishStagingFailure(it, retainStagingFailure) }
                }
            }
        } finally {
            _isUploadingAttachment.value = false
            // Within a picked batch the bar stays up between pictures; the batch clears it.
            if (attachmentBatch == null) _uploadProgress.value = null
        }
        return failedCount
    }

    fun removePendingAttachment(attachmentId: String) {
        val staged = synchronized(stagingLock) {
            stagingRecords[attachmentId]?.also { record ->
                record.cancelled = true
                stagingRecords.remove(attachmentId)
            }
        }
        if (staged != null) {
            staged.job?.cancel()
            publishStagingList()
            _attachmentUploadStates.update { it - attachmentId }
            return
        }
        val client = activeClient()
        val toRemove = _pendingAttachments.value.firstOrNull { it.id == attachmentId } ?: return
        _pendingAttachments.value = _pendingAttachments.value.filter { it.id != attachmentId }
        _attachmentUploadStates.update { it - attachmentId }
        if (instanceId.isNotEmpty() && deviceId.isNotEmpty()) {
            viewModelScope.launch(kotlinx.coroutines.Dispatchers.IO) {
                chatCache.removeAttachmentImage(instanceId, deviceId, chatId, attachmentId)
            }
        }
        if (client != null) {
            viewModelScope.launch {
                try { client.removeAttachment(chatId, toRemove.id) } catch (_: Exception) {}
            }
        }
    }

    suspend fun attachmentImageData(attachment: AidenMessageAttachment): ByteArray? {
        if (instanceId.isEmpty() || deviceId.isEmpty() ||
            attachment.kind != AidenAttachmentKind.IMAGE
        ) return null

        val loadKey = "$instanceId\u001f$deviceId\u001f$chatId\u001f${attachment.id}"
        val request = attachmentImageLoadMutex.withLock {
            attachmentImageLoads[loadKey] ?: viewModelScope.async {
                loadAttachmentImageData(attachment)
            }.also { attachmentImageLoads[loadKey] = it }
        }
        return try {
            request.await()
        } finally {
            attachmentImageLoadMutex.withLock {
                if (attachmentImageLoads[loadKey] === request && request.isCompleted) {
                    attachmentImageLoads.remove(loadKey)
                }
            }
        }
    }

    private suspend fun loadAttachmentImageData(attachment: AidenMessageAttachment): ByteArray? {

        withContext(kotlinx.coroutines.Dispatchers.IO) {
            chatCache.attachmentImage(instanceId, deviceId, chatId, attachment)
        }?.let { return it }
        val client = activeClient() ?: return null
        return try {
            val content = client.attachmentContent(chatId, attachment.id)
            if (activeClient() !== client || coordinator.activeInstanceId != instanceId ||
                coordinator.installationStore.activeInstallation?.deviceId != deviceId
            ) return null
            if (!content.mimeType.equals(attachment.mimeType, ignoreCase = true)) return null
            val validated = AidenAttachmentImageValidation.validatedData(
                content.data,
                attachment.mimeType,
                attachment.size
            ) ?: return null
            withContext(kotlinx.coroutines.Dispatchers.IO) {
                chatCache.saveAttachmentImage(validated, instanceId, deviceId, chatId, attachment)
            }
            validated
        } catch (_: Exception) {
            null
        }
    }

    private fun showRecoveryWarning(message: String?) {
        _presentedError.value = message
        recoveryWarning = message
    }

    private fun clearRecoveryWarning() {
        if (recoveryWarning != null && _presentedError.value == recoveryWarning) _presentedError.value = null
        recoveryWarning = null
    }

    private fun startStreaming(originalStream: AidenChatCache.ActiveStream) {
        val client = activeClient() ?: return
        if (activeStreamId != originalStream.streamId) _answeredApproval.value = null
        activeStreamId = originalStream.streamId
        streamStartMessageIds = _chat.value?.messages.orEmpty().mapTo(HashSet()) { it.id }
        endedReply = null
        if (_streamState.value == null) _streamState.value = AidenStreamState.RECONCILING
        terminalReconciliationJob?.cancel()
        terminalReconciliationJob = null
        cancelVisualSnapshotRefresh()
        streamJob?.cancel()
        streamJob = viewModelScope.launch {
            var stream = originalStream
            val terminalReplayGate = AidenTerminalReplayGate()
            val recovery = AidenStreamNetworkRecovery(networkAvailability, nowMilliseconds = recoveryClock)
            val onWaiting: (Boolean) -> Unit = { waiting -> setWaitingForNetwork(waiting, stream.streamId) }

            while (activeStreamId == stream.streamId) {
                try {
                    val terminal = client.openStream(chatId, stream.streamId, lastEventId = stream.lastSequence).firstOrNull { event ->
                        if (activeStreamId != stream.streamId) return@firstOrNull true
                        if (event.streamId != stream.streamId) return@firstOrNull false
                        clearRecoveryWarning()
                        if (event.sequence <= stream.lastSequence) return@firstOrNull false
                        val hasSequenceGap = event.sequence != stream.lastSequence + 1
                        if (event.type != AidenRemoteEventType.SNAPSHOT && hasSequenceGap) {
                            reconcileChat()
                        }
                        apply(event, hasSequenceGap = hasSequenceGap)
                        // A terminal frame ends transport even if the authoritative
                        // transcript fetch failed and needs independent retries.
                        if (event.terminal || activeStreamId != stream.streamId) return@firstOrNull true
                        stream.lastSequence = event.sequence
                        false
                    }
                    if (terminal != null || activeStreamId != stream.streamId) return@launch

                    // A stream that ended without a terminal frame is a lost
                    // stream too: offline, park before any status probe.
                    if (!recovery.shouldProbeAfterStreamFailure(onWaiting)) continue
                    if (activeStreamId != stream.streamId) return@launch
                    val status = client.streamStatus(chatId, stream.streamId)
                    if (activeStreamId != stream.streamId) return@launch
                    recovery.recordHealthy()
                    clearRecoveryWarning()
                    apply(status, stream.streamId)
                    if (status.state.isTerminal) {
                        if (terminalReplayGate.shouldReplay(status.state)) continue
                        finishStream(stream.streamId)
                        return@launch
                    }
                    delay(500)
                } catch (e: Exception) {
                    if (e is CancellationException) return@launch
                    // Offline: park without probing, warning, or spending backoff,
                    // then reopen after the last applied sequence.
                    if (!recovery.shouldProbeAfterStreamFailure(onWaiting)) continue
                    if (activeStreamId != stream.streamId) return@launch
                    try {
                        val status = client.streamStatus(chatId, stream.streamId)
                        if (activeStreamId != stream.streamId) return@launch
                        recovery.recordHealthy()
                        clearRecoveryWarning()
                        apply(status, stream.streamId)
                        if (status.state.isTerminal) {
                            if (terminalReplayGate.shouldReplay(status.state)) continue
                            finishStream(stream.streamId)
                            return@launch
                        }
                        delay(1000)
                    } catch (inner: Exception) {
                        if (inner is CancellationException) return@launch
                        if (AidenTerminalReconciliation.isDefinitiveMissingStream(inner)) {
                            if (reconcileMissingStream(stream)) return@launch
                        }
                        recovery.recoverAfterProbeFailure(
                            minimumDelayMilliseconds = AidenStreamNetworkRecovery.serverRequestedDelayMilliseconds(inner),
                            onBackoff = { showRecoveryWarning(inner.localizedMessage) },
                            onWaiting = onWaiting
                        )
                        continue
                    }
                }
            }
        }
    }

    private fun setWaitingForNetwork(waiting: Boolean, streamId: String) {
        if (waiting) {
            if (activeStreamId != streamId) return
            // Losing the network is not an error: drop any stale recovery warning.
            clearRecoveryWarning()
            networkWaitStreamId = streamId
            _isWaitingForNetwork.value = true
        } else if (networkWaitStreamId == streamId) {
            networkWaitStreamId = null
            _isWaitingForNetwork.value = false
        }
    }

    private suspend fun apply(event: AidenRemoteStreamEvent, hasSequenceGap: Boolean = false) {
        if (activeStreamId != event.streamId) return
        val isDelta = event.type == AidenRemoteEventType.TEXT_DELTA || event.type == AidenRemoteEventType.REASONING_DELTA
        // Timeline offsets and terminal states describe the text received so far,
        // so everything received is shown first, including a held word. Snapshots
        // replace or suppress live text, so queued fragments must be dropped instead.
        if (!isDelta && event.type != AidenRemoteEventType.SNAPSHOT && gapRecoveryStreamId != event.streamId) {
            liveTranscript.flush()
            liveReveal.flush()
        }
        when (event.type) {
            AidenRemoteEventType.SNAPSHOT -> {
                val alreadyInGapRecovery = gapRecoveryStreamId == event.streamId
                val isReset = event.payload?.reason == "reset" && !hasSequenceGap && !alreadyInGapRecovery
                liveTranscript.reset()
                liveReveal.reset()
                if (isReset) {
                    _streamState.value = AidenStreamState.RECONCILING
                    reconcileChat()
                } else {
                    gapRecoveryStreamId = event.streamId
                    if (!alreadyInGapRecovery) {
                        _tools.value = emptyList()
                        _activityTimeline.value = null
                        _streamState.value = AidenStreamState.RECONCILING
                        reconcileChat()
                        recoverGapStreamAuthority(event.streamId)
                    }
                }
            }
            AidenRemoteEventType.STATUS -> {
                val stateStr = event.payload?.state
                val state = stateStr?.let { s ->
                    try { AidenStreamState.valueOf(s.uppercase()) } catch (_: Exception) { null }
                }
                if (state != null) {
                    if (state == AidenStreamState.WAITING_FOR_APPROVAL) {
                        restorePendingApproval(event.streamId)
                    } else if (gapRecoveryStreamId == event.streamId && (_pendingApproval.value != null || _pendingQuestion.value != null)) {
                        restorePendingApproval(event.streamId)
                        if (_pendingApproval.value == null && _pendingQuestion.value == null && _streamState.value?.isTerminal != true) {
                            _streamState.value = state
                        }
                    } else {
                        _streamState.value = state
                        _pendingApproval.value = null
                        _pendingQuestion.value = null
                    }
                }
            }
            AidenRemoteEventType.TEXT_DELTA -> {
                if (gapRecoveryStreamId == event.streamId) {
                    if (_pendingApproval.value == null && _pendingQuestion.value == null) {
                        _streamState.value = AidenStreamState.RUNNING
                    }
                } else {
                    val delta = event.payload?.text ?: ""
                    liveTranscript.appendText(delta)
                    _streamState.value = AidenStreamState.RUNNING
                }
            }
            AidenRemoteEventType.REASONING_DELTA -> {
                if (gapRecoveryStreamId != event.streamId) {
                    val delta = event.payload?.text ?: ""
                    liveTranscript.appendReasoning(delta)
                }
            }
            AidenRemoteEventType.TOOL_STARTED -> {
                val id = event.payload?.toolId
                val name = event.payload?.name
                if (id != null && name != null) {
                    _tools.value = _tools.value + AidenLiveTool(id = id, name = name, status = null)
                }
            }
            AidenRemoteEventType.TOOL_FINISHED -> {
                val id = event.payload?.toolId
                val status = event.payload?.status
                if (id != null) {
                    _tools.value = _tools.value.map { if (it.id == id) it.copy(status = status) else it }
                }
            }
            AidenRemoteEventType.TIMELINE -> {
                event.payload?.timeline?.let { timeline ->
                    _activityTimeline.value = timeline
                    _imageArrivalRevealGenerationIds.update {
                        AidenImageGenerationPlaceholderState.armedArrivalReveals(it, timeline)
                    }
                }
            }
            AidenRemoteEventType.APPROVAL_REQUIRED -> {
                restorePendingApproval(event.streamId)
            }
            AidenRemoteEventType.QUESTION_REQUIRED -> {
                // Resolving an approval on the Mac emits the surviving question
                // with no running status in between, so a cached approval may
                // already be gone. Re-read approval authority first: its null
                // path restores the question, and a still-pending approval
                // keeps precedence while the question card refreshes with it.
                if (_pendingApproval.value != null) {
                    restorePendingApproval(event.streamId)
                } else {
                    restorePendingQuestion(event.streamId)
                }
            }
            AidenRemoteEventType.ERROR -> {
                _pendingApproval.value = null
                _pendingQuestion.value = null
                _presentedError.value = null
                _streamState.value = AidenStreamState.ERROR
                endedReply = endedWith(event.streamId, AidenMessageOutcomeStatus.FAILED)
                finishStream(event.streamId)
            }
            AidenRemoteEventType.CANCELLED -> {
                _pendingApproval.value = null
                _pendingQuestion.value = null
                _streamState.value = AidenStreamState.CANCELLED
                endedReply = endedWith(event.streamId, AidenMessageOutcomeStatus.CANCELLED)
                finishStream(event.streamId)
            }
            AidenRemoteEventType.DONE -> {
                _pendingApproval.value = null
                _pendingQuestion.value = null
                if (gapRecoveryStreamId == event.streamId) {
                    val messageId = event.payload?.messageId
                    if (messageId != null && _chat.value?.messages?.any { it.id == messageId } == true) {
                        liveTranscript.reset()
                        liveReveal.reset()
                        _tools.value = emptyList()
                        _activityTimeline.value = null
                    }
                }
                _streamState.value = AidenStreamState.DONE
                endedReply = event.payload?.messageId?.let { EndedReply(event.streamId, it) }
                finishStream(event.streamId)
            }
            AidenRemoteEventType.HEARTBEAT -> {}
            else -> {}
        }
    }

    private suspend fun recoverGapStreamAuthority(streamId: String) {
        val client = activeClient() ?: return
        if (activeStreamId != streamId || _streamState.value?.isTerminal == true) return
        try {
            val status = client.streamStatus(chatId, streamId)
            if (activeClient() !== client || activeStreamId != streamId ||
                status.streamId != streamId || status.chatId != chatId ||
                _streamState.value?.isTerminal == true
            ) return
            if (status.state.isTerminal) {
                _pendingApproval.value = null
                _pendingQuestion.value = null
                return
            }
            apply(status, streamId)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            // Gap authority probes are best-effort: the stream's replayed tail
            // and normal disconnect recovery still run if the status read fails.
        }
    }

    private suspend fun apply(status: AidenStreamStatus, streamId: String) {
        if (activeStreamId != streamId || status.streamId != streamId || status.chatId != chatId) return
        if (status.state == AidenStreamState.WAITING_FOR_APPROVAL) {
            restorePendingApproval(streamId)
            return
        }
        _pendingApproval.value = null
        _pendingQuestion.value = null
        _streamState.value = status.state
    }

    private var approvalSnapshotGeneration = 0L
    private data class ApprovalSnapshotRead(
        val streamId: String, val client: AidenRemoteClient,
        val approval: AidenPendingApproval?, val state: AidenStreamState?
    )
    private var approvalSnapshotInFlight: ApprovalSnapshotRead? = null

    internal suspend fun restorePendingApproval(streamId: String, isFallback: Boolean = false) {
        val client = activeClient() ?: return
        if (activeStreamId != streamId || _streamState.value?.isTerminal == true) return
        if (isFallback && approvalSnapshotInFlight?.let { it.streamId == streamId && it.client === client &&
                it.approval == _pendingApproval.value && it.state == _streamState.value } == true) return
        val snapshotGeneration = ++approvalSnapshotGeneration
        approvalSnapshotInFlight = ApprovalSnapshotRead(streamId, client, _pendingApproval.value, _streamState.value)
        val expectedApproval = _pendingApproval.value
        val expectedState = _streamState.value
        try {
            val snapshot = client.streamApproval(streamId)
            if (activeClient() !== client || activeStreamId != streamId ||
                snapshotGeneration != approvalSnapshotGeneration ||
                _pendingApproval.value != expectedApproval || _streamState.value != expectedState) return
            val approval = AidenPendingApprovalResolution.resolve(
                snapshot.approval,
                streamId = streamId,
                chatId = chatId,
                capabilities = approvalCapabilities()
            )
            if (approval != null) {
                _pendingApproval.value = approval
                _streamState.value = AidenStreamState.WAITING_FOR_APPROVAL
                // A question prompt may be pending alongside the approval; a
                // null snapshot only clears stale card state.
                restorePendingQuestion(streamId, reconcilesOnNil = false)
            } else {
                _pendingApproval.value = null
                // A pending question shares waiting_for_approval; check its
                // snapshot before declaring a reconcile gap.
                restorePendingQuestion(streamId)
            }
        } catch (_: Exception) {
            if (activeClient() !== client || activeStreamId != streamId ||
                snapshotGeneration != approvalSnapshotGeneration ||
                _pendingApproval.value != expectedApproval || _streamState.value != expectedState) return
            _pendingApproval.value = null
            restorePendingQuestion(streamId)
        } finally {
            if (snapshotGeneration == approvalSnapshotGeneration) approvalSnapshotInFlight = null
        }
    }

    private var questionSnapshotGeneration = 0L

    // Restores the pending `ask_user_question` prompt for this stream. The
    // Mac projects the wait as `waiting_for_approval`, so this is also the
    // fallback when the approval snapshot comes back empty.
    internal suspend fun restorePendingQuestion(streamId: String, reconcilesOnNil: Boolean = true) {
        val client = activeClient() ?: return
        if (activeStreamId != streamId || _streamState.value?.isTerminal == true) return
        if (!supportsQuestionPrompts()) {
            _pendingQuestion.value = null
            if (reconcilesOnNil && _pendingApproval.value == null) {
                _streamState.value = AidenStreamState.RECONCILING
            }
            return
        }
        val snapshotGeneration = ++questionSnapshotGeneration
        val expectedQuestion = _pendingQuestion.value
        val expectedState = _streamState.value
        try {
            val snapshot = client.streamQuestion(streamId)
            if (activeClient() !== client || activeStreamId != streamId ||
                snapshotGeneration != questionSnapshotGeneration ||
                _pendingQuestion.value != expectedQuestion || _streamState.value != expectedState) return
            val question = AidenPendingQuestionResolution.resolve(
                snapshot.question,
                streamId = streamId,
                chatId = chatId,
                canRespond = canRespondToQuestions()
            )
            if (question != null) {
                _pendingQuestion.value = question
                _streamState.value = AidenStreamState.WAITING_FOR_APPROVAL
            } else {
                _pendingQuestion.value = null
                if (reconcilesOnNil && _pendingApproval.value == null) {
                    _streamState.value = AidenStreamState.RECONCILING
                }
            }
        } catch (_: Exception) {
            if (activeClient() !== client || activeStreamId != streamId ||
                snapshotGeneration != questionSnapshotGeneration ||
                _pendingQuestion.value != expectedQuestion || _streamState.value != expectedState) return
            _pendingQuestion.value = null
            if (reconcilesOnNil && _pendingApproval.value == null) {
                _streamState.value = AidenStreamState.RECONCILING
            }
        }
    }

    private fun supportsQuestionPrompts(): Boolean =
        coordinator.serverInfo.value?.supportsQuestionPrompts == true

    private fun canRespondToQuestions(): Boolean {
        val installation = coordinator.installationStore.activeInstallation
        if (_chat.value == null || coordinator.activeInstanceId != instanceId ||
            installation?.instanceId != instanceId || installation.deviceId != deviceId
        ) {
            return false
        }
        return installation.hasNegotiatedAccess(AidenRemoteCapability.QUESTIONS_RESPOND) &&
            (_chat.value?.botId == null ||
                (installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_READ) &&
                 installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_WRITE)))
    }

    val canControlCurrentRun: Boolean
        get() {
            val installation = installationForProgress() ?: return false
            val currentChat = _chat.value ?: return false
            return coordinator.connectionState.value == AidenConnectionState.CONNECTED &&
                activeStreamId != null && _streamState.value?.isTerminal == false &&
                installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE) &&
                (currentChat.botId == null ||
                    (installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_READ) &&
                     installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_WRITE)))
        }

    fun cancelTurn() {
        if (activeStreamId == null && foreignRunId != null) {
            cancelForeignRun()
            return
        }
        if (!canControlCurrentRun || _isStopping.value) return
        val client = activeClient() ?: return
        val streamId = activeStreamId ?: return
        _isStopping.value = true
        viewModelScope.launch {
            try {
                cancelStreamOnce(client, streamId)
            } finally {
                _isStopping.value = false
            }
        }
    }

    /** Suspends until the cancel request resolves. A mismatched or failed
     * cancel leaves the draft and stream untouched and reports the error. */
    private suspend fun cancelStreamOnce(client: AidenRemoteClient, streamId: String) {
        try {
            val status = client.cancelStream(streamId)
            if (activeClient() !== client || activeStreamId != streamId ||
                _streamState.value?.isTerminal == true) return
            if (status.streamId != streamId || status.chatId != chatId) {
                _presentedError.value = "Stop was not confirmed. Check the current run before trying again."
                return
            }
            apply(status, streamId)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (activeClient() === client && activeStreamId == streamId &&
                _streamState.value?.isTerminal != true) {
                _presentedError.value = "Stop was not confirmed. Check the current run before trying again."
            }
        }
    }

    val supportsRunInput: Boolean
        get() = coordinator.serverInfo.value?.supportsChatRunInput == true

    private val isStreamingNow: Boolean
        get() = _streamState.value != null && !_streamState.value!!.isTerminal

    /** The busy composer shows the Queue/Steer pill whenever the server
     * negotiated the feature, even with an empty draft (dimmed) so a mode can
     * be picked before typing. Old servers keep the Stop-only control. */
    val showsRunInputOptions: Boolean
        get() = AidenRunInputPresentation.offersRunInput(
            isStreaming = isStreamingNow,
            canControl = canControlCurrentRun,
            supports = supportsRunInput
        )

    val canSubmitRunInput: Boolean
        get() = AidenRunInputPresentation.canSubmitRunInput(
            offered = showsRunInputOptions && _pendingSend.value == null && _sendRecoveryError.value == null && _pendingAttachments.value.isEmpty() && _stagingAttachments.value.isEmpty() && _selectedSkill.value == null,
            hasDraft = _draft.value.trim().isNotEmpty(),
            isSubmitting = _isSubmittingRunInput.value,
            isStopping = _isStopping.value
        )

    /** Picks the busy composer's mode for the rest of the current run. */
    fun setRunInputMode(mode: AidenStreamInputMode) {
        if (!isStreamingNow) return
        _runInputMode.value = mode
    }

    fun submitRunInput(mode: AidenStreamInputMode, retry: Boolean = false) {
        val saved = if (retry) _pendingSend.value else null
        val text = saved?.request?.text ?: _draft.value.trim()
        if ((if (retry) !canRetrySend else !canSubmitRunInput) || text.isEmpty()) return
        val client = activeClient() ?: return
        val streamId = saved?.streamId ?: activeStreamId ?: return
        val key = if (saved != null) UUID.fromString(saved.key) else if (AidenRunInputPresentation.reusesIdempotencyKey(
                lastRunInputAttempt, streamId, mode, text
            )) lastRunInputAttempt!!.key else UUID.randomUUID()
        val attempt = AidenRunInputPresentation.Attempt(key, streamId, mode, text)
        lastRunInputAttempt = attempt
        val pairingCreatedAt = pairingCreatedAt()
        _isSubmittingRunInput.value = true
        // The draft clears the moment the input leaves, like a sent message; it comes back if the
        // Mac rejects or never confirms it and nothing new was typed meanwhile. Only the screen
        // clears now: the saved draft is the text's durable copy until the Mac admits it, so a
        // rejection that lands after this screen or pairing changed still leaves it on disk.
        // A retry resends the saved text, not the draft.
        val draftBeforeSend = _draft.value
        val draftAfterSend = if (retry) draftBeforeSend else AidenRunInputPresentation.consumedDraft(text, draftBeforeSend)
        if (!retry) consumeRunInputDraft(text, persist = false)
        fun restoreDraft() { if (!retry) restoreRunInputDraft(text, draftBeforeSend, draftAfterSend) }
        viewModelScope.launch {
            try {
                val session = draftSession ?: error("The chat draft is not ready.")
                val pending = saved ?: AidenChatDraftStore.PendingSend(deviceId, AidenTurnStart(text), key.toString(), System.currentTimeMillis(), emptyList(), streamId, mode)
                withContext(ioDispatcher) { draftStore.savePendingSend(pending, session) }
                _pendingSend.value = pending
                _isPendingSendRefusedBecauseBusy.value = false
                check(pending.canRetry() && activeClient() === client) { "The saved request is no longer safe to retry. Check the conversation on your desktop." }
                val result = client.submitStreamInput(
                    id = streamId,
                    input = AidenStreamInputRequest(mode = mode, text = text),
                    idempotencyKey = key
                )
                // The response must bind to the stream that was displayed when
                // the submission left; a mismatched receipt is never trusted.
                if (result.streamId != streamId || result.chatId != chatId || result.mode != mode) {
                    if (activeClient() !== client) return@launch
                    restoreDraft()
                    _presentedError.value =
                        "The run input was not confirmed. Your draft is back — check the chat before trying again."
                    return@launch
                }
                if (pairingCreatedAt?.let(::isPairingRetained) != true) return@launch
                withContext(ioDispatcher) {
                    draftStore.settlePendingSend(key.toString(), session)
                    // The admitted text leaves the saved draft under the same ownership, so a
                    // screen or client change before this answer cannot offer it again. A draft
                    // typed and saved since is left alone.
                    if (!retry && AidenRunInputPresentation.consumesDraft(result)) draftStore.consumeDraft(text, draftBeforeSend, session)
                }
                if (activeClient() !== client) return@launch
                _pendingSend.value = null
                _isPendingSendRefusedBecauseBusy.value = false
                if (lastRunInputAttempt == attempt) lastRunInputAttempt = null
                if (AidenRunInputPresentation.consumesDraft(result)) {
                    if (retry) consumeRunInputDraft(text) else draftWriter?.writeSoon(_draft.value)
                    AidenRunInputPresentation.receipt(result)?.let { showRunInputReceipt(it) }
                    // The Mac persisted the message before queue admission;
                    // pull it into the transcript without waiting for the
                    // next turn.
                    reconcileChat()
                } else {
                    restoreDraft()
                    _presentedError.value = AidenRunInputPresentation.rejectionMessage(result.reason)
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (activeClient() === client) {
                    restoreDraft()
                    _presentedError.value =
                        "The run input was not confirmed. Your draft is back — check the chat before trying again."
                }
            } finally {
                _isSubmittingRunInput.value = false
            }
        }
    }

    val appControlsCache = sbtbiswas.AidenOnTheGo.models.AidenAppControlCache()
    val appProposalsCache = sbtbiswas.AidenOnTheGo.models.AidenAppProposalCache()
    private var appControlsRefreshJob: Job? = null
    val canReadAppControls: Boolean
        get() = !isReadOnlyPresentation && _chat.value?.botId == null &&
            coordinator.serverInfo.value?.supportsChatUiPanels == true &&
            installationForProgress()?.hasNegotiatedAccess(AidenRemoteCapability.APP_CONTROLS_READ) == true
    val canRespondAppControls: Boolean
        get() = canReadAppControls &&
            installationForProgress()?.hasNegotiatedAccess(AidenRemoteCapability.APP_CONTROLS_RESPOND) == true
    val canReadAppProposals: Boolean
        get() = canReadAppControls &&
            installationForProgress()?.hasNegotiatedAccess(AidenRemoteCapability.APP_PROPOSALS_READ) == true

    suspend fun loadAppControls(panel: AidenAppControlPanel): AidenAppControlSnapshot = appControlsCache.load(panel, ::readAppControls)
    private suspend fun readAppControls(panel: AidenAppControlPanel): AidenAppControlSnapshot {
        check(canReadAppControls && panel.workspaceId == _chat.value?.workspaceId)
        val client = activeClient() ?: error("Host disconnected")
        val result = client.appControls(chatId, panel.id)
        check(activeClient() === client && canReadAppControls) { "Host changed" }
        return result
    }
    suspend fun applyAppControl(panel: AidenAppControlPanel, operation: AidenAppControlOperation): AidenAppControlReceipt {
        check(canReadAppControls && panel.workspaceId == _chat.value?.workspaceId && installationForProgress()?.hasNegotiatedAccess(AidenRemoteCapability.APP_CONTROLS_RESPOND) == true)
        val client = activeClient() ?: error("Host disconnected")
        val result = client.applyAppControl(chatId, panel.id, operation)
        check(activeClient() === client && canReadAppControls) { "Host changed" }
        appControlsCache.refresh(::readAppControls)
        return result
    }

    suspend fun loadAppProposal(proposal: AidenAppProposalRef): AidenAppProposalView =
        appProposalsCache.load(proposal, ::readAppProposal)

    private suspend fun readAppProposal(proposal: AidenAppProposalRef): AidenAppProposalView {
        check(canReadAppProposals)
        val client = activeClient() ?: error("Host disconnected")
        val result = client.appProposal(chatId, proposal.id)
        check(activeClient() === client && canReadAppProposals) { "Host changed" }
        return result
    }

    suspend fun respondAppProposal(
        proposal: AidenAppProposalRef,
        decision: AidenAppProposalDecision
    ): AidenAppProposalView {
        check(
            canReadAppProposals &&
                installationForProgress()?.hasNegotiatedAccess(AidenRemoteCapability.APP_CONTROLS_RESPOND) == true
        )
        val client = activeClient() ?: error("Host disconnected")
        val result = client.respondAppProposal(chatId, proposal.id, decision)
        check(activeClient() === client && canReadAppProposals) { "Host changed" }
        appProposalsCache.update(result)
        return result
    }

    // MARK: - Slice G composer power

    /** Skills require the negotiated grant in addition to the advertised
     * feature; old servers hide the palette and sends stay ordinary text. */
    val canUseSkills: Boolean
        get() = coordinator.serverInfo.value?.supportsChatSkills == true &&
            !isReadOnlyPresentation &&
            installationForProgress()?.hasNegotiatedAccess(AidenRemoteCapability.SKILLS_INVOKE) == true

    /** Roster mentions reuse the negotiated progress read the subagent sheet
     * already gates on. */
    val canMentionAgents: Boolean get() = canReadAgentRoster

    /** File mentions ride the existing bounded file-index grants; bot chats
     * use the bot-conversation index, workspace chats the workspace index. */
    val canMentionFiles: Boolean
        get() = !isReadOnlyPresentation &&
            installationForProgress()?.hasNegotiatedAccess(AidenRemoteCapability.FILES_READ) == true

    private val _skillCatalog = MutableStateFlow<List<AidenRemoteSkillCatalogEntry>>(emptyList())
    val skillCatalog: StateFlow<List<AidenRemoteSkillCatalogEntry>> = _skillCatalog.asStateFlow()
    private val _selectedSkill = MutableStateFlow<AidenRemoteSkillCatalogEntry?>(null)
    val selectedSkill: StateFlow<AidenRemoteSkillCatalogEntry?> = _selectedSkill.asStateFlow()
    private val _mentionAgents = MutableStateFlow<List<AidenChatAgent>?>(null)
    private val _mentionFiles = MutableStateFlow<List<AidenWorkspaceFileEntry>>(emptyList())
    private var skillCatalogLoaded = false
    private var skillCatalogRetryPending = true
    private var mentionAgentsLoaded = false
    private var mentionAgentsRetryPending = true
    private var mentionFilesLoaded = false
    private var mentionFilesRetryPending = true
    private var skillCatalogJob: Job? = null
    private var mentionAgentsJob: Job? = null
    private var mentionFilesJob: Job? = null

    /** The active trailing `/query` or `@query` token, or null while the draft
     * tail is ordinary text. Skill triggers stay hidden during a run: stream
     * inputs cannot carry a skill lease, so offering the palette mid-flight
     * would imply the selection applies to the steer. */
    private fun composerSuggestionQuery(draft: String, streaming: Boolean): AidenComposerSuggestionQuery? {
        val query = AidenComposerSuggestionQuery.parse(draft) ?: return null
        return when (query.kind) {
            AidenComposerSuggestionQuery.Kind.SKILL ->
                if (canUseSkills && !streaming) query else null
            AidenComposerSuggestionQuery.Kind.MENTION ->
                if (canMentionAgents || canMentionFiles) query else null
        }
    }

    /** Composed palette state: the query derives from the draft tail and the
     * rows from the fetched catalogs, so a single combined flow keeps
     * collection at the composer edge instead of the screen. */
    val composerSuggestions: StateFlow<List<AidenComposerSuggestion>> = combine(
        combine(_draft, _streamState, _skillCatalog) { draft, stream, catalog -> Triple(draft, stream, catalog) },
        combine(_agentRoster, _mentionAgents, _mentionFiles) { roster, agents, files -> Triple(roster, agents, files) },
        coordinator.serverInfo
    ) { (draft, streamState, catalog), (roster, mentionAgents, mentionFiles), _ ->
        val streaming = streamState != null && !streamState.isTerminal
        val query = composerSuggestionQuery(draft, streaming) ?: return@combine emptyList()
        when (query.kind) {
            AidenComposerSuggestionQuery.Kind.SKILL ->
                catalog
                    .filter { query.matches(it.name) }
                    .sortedWith { a, b -> query.compare(a.name, b.name) }
                    .take(AidenComposerSuggestion.MAX_VISIBLE_ROWS)
                    .map { AidenComposerSuggestion.Skill(it) }
            AidenComposerSuggestionQuery.Kind.MENTION -> {
                val rows = mutableListOf<AidenComposerSuggestion>()
                if (canMentionAgents) {
                    (roster?.agents ?: mentionAgents.orEmpty())
                        .filter { query.matches(it.label) }
                        .sortedWith { a, b -> query.compare(a.label, b.label) }
                        .forEach { rows.add(AidenComposerSuggestion.Agent(it)) }
                }
                if (canMentionFiles) {
                    mentionFiles
                        .filter {
                            it.kind == AidenWorkspaceFileKind.FILE &&
                                (query.matches(it.displayPath) || query.matches(it.name))
                        }
                        .sortedWith { a, b -> query.compare(a.displayPath, b.displayPath) }
                        .forEach { rows.add(AidenComposerSuggestion.File(it)) }
                }
                rows.take(AidenComposerSuggestion.MAX_VISIBLE_ROWS)
            }
        }
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    /** Selects a palette skill, consuming the `/query` token. The lease is
     * redeemed by the Mac at turn admission; the catalog row is never an
     * authority by itself. */
    fun selectSkillSuggestion(entry: AidenRemoteSkillCatalogEntry) {
        val query = composerSuggestionQuery(_draft.value, isStreamingNow) ?: return
        if (!entry.available || query.kind != AidenComposerSuggestionQuery.Kind.SKILL) return
        _selectedSkill.value = entry
        updateDraft(_draft.value.removeRange(query.tokenStart, _draft.value.length))
    }

    fun clearSelectedSkill() {
        _selectedSkill.value = null
    }

    /** Replaces the trailing `@query` token with the chosen display text.
     * Insertions are plain user text; the Mac assigns no client-side mention
     * semantics beyond what the model already sees. */
    fun selectMentionSuggestion(suggestion: AidenComposerSuggestion) {
        val query = composerSuggestionQuery(_draft.value, isStreamingNow) ?: return
        if (query.kind != AidenComposerSuggestionQuery.Kind.MENTION) return
        val insertion = when (suggestion) {
            is AidenComposerSuggestion.Agent -> "@${suggestion.agent.label} "
            is AidenComposerSuggestion.File -> "@${suggestion.entry.displayPath} "
            is AidenComposerSuggestion.Skill -> return
        }
        updateDraft(_draft.value.replaceRange(query.tokenStart, _draft.value.length, insertion))
    }

    /** Lazy per-open fetch: a trigger kind appearing for the first time kicks
     * off its bounded read. Failures may retry on the next palette open; a
     * completed read is reused for the chat's lifetime. */
    private fun prefetchComposerSuggestionData() {
        when (composerSuggestionQuery(_draft.value, isStreamingNow)?.kind) {
            AidenComposerSuggestionQuery.Kind.SKILL -> ensureSkillCatalog()
            AidenComposerSuggestionQuery.Kind.MENTION -> {
                ensureMentionAgents()
                ensureMentionFiles()
            }
            null -> {
                skillCatalogRetryPending = true
                mentionAgentsRetryPending = true
                mentionFilesRetryPending = true
            }
        }
    }

    private fun ensureSkillCatalog() {
        if (!skillCatalogRetryPending || skillCatalogLoaded || skillCatalogJob?.isActive == true) return
        val client = activeClient() ?: return
        skillCatalogRetryPending = false
        skillCatalogJob = viewModelScope.launch {
            try {
                val catalog = client.chatSkills(chatId)
                if (activeClient() === client) {
                    _skillCatalog.value = catalog.skills
                    skillCatalogLoaded = true
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                handleComposerPrefetchError(e)
            }
        }
    }

    private fun ensureMentionAgents() {
        if (!canMentionAgents || !mentionAgentsRetryPending || mentionAgentsLoaded ||
            mentionAgentsJob?.isActive == true || _agentRoster.value != null) return
        val client = activeClient() ?: return
        mentionAgentsRetryPending = false
        mentionAgentsJob = viewModelScope.launch {
            try {
                val roster = client.chatAgents(chatId)
                if (activeClient() === client) {
                    _mentionAgents.value = if (roster.availability == AidenChatProgressAvailability.READY) {
                        roster.agents
                    } else {
                        emptyList()
                    }
                    mentionAgentsLoaded = true
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                handleComposerPrefetchError(e)
            }
        }
    }

    private fun ensureMentionFiles() {
        if (!canMentionFiles || !mentionFilesRetryPending || mentionFilesLoaded ||
            mentionFilesJob?.isActive == true) return
        val client = activeClient() ?: return
        val currentChat = _chat.value ?: return
        mentionFilesRetryPending = false
        mentionFilesJob = viewModelScope.launch {
            try {
                val index = if (currentChat.isBotChat) {
                    client.botConversationFiles(currentChat.id)
                } else {
                    client.workspaceFiles(currentChat.workspaceId)
                }
                if (activeClient() === client) {
                    _mentionFiles.value = index.entries
                    mentionFilesLoaded = true
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                handleComposerPrefetchError(e)
            }
        }
    }

    /** Composer prefetch reads are advisory: they retry on the next palette
     * open. Only an explicit revocation tears the pairing down, matching the
     * progress-observation convention. */
    private fun handleComposerPrefetchError(error: Throwable) {
        if (isProgressCredentialRevoked(error) &&
            coordinator.installationStore.activeInstallation?.instanceId == instanceId) {
            coordinator.removeInstallation(instanceId)
        }
    }

    /** Removes the submitted text from the composer; with [persist] false the saved draft keeps it. */
    private fun consumeRunInputDraft(text: String, persist: Boolean = true) {
        val remaining = AidenRunInputPresentation.consumedDraft(text, _draft.value)
        if (remaining != _draft.value) {
            _draft.value = remaining
            if (persist) draftWriter?.writeSoon(remaining)
        }
    }

    /**
     * Puts a draft back after a run input the Mac rejected or never confirmed. Text typed since
     * it was cleared is kept under the rejected text, as a failed send keeps it.
     */
    private fun restoreRunInputDraft(submitted: String, previous: String, remaining: String) {
        if (previous == remaining) return
        val current = _draft.value
        val restored = if (current == remaining) previous else AidenDraftSendReconciliation.failedDraft(submitted, current)
        if (restored == current) return
        _draft.value = restored
        draftWriter?.writeSoon(restored)
    }

    private fun showRunInputReceipt(text: String) {
        runInputReceiptToken++
        val token = runInputReceiptToken
        _runInputReceipt.value = text
        viewModelScope.launch {
            delay(4000)
            if (runInputReceiptToken == token) _runInputReceipt.value = null
        }
    }

    // --- Contract revision 24: runs started on the Mac or by the scheduler ---

    private class ForeignRunSuperseded : Exception()

    private var foreignRunId: String? = null
    private var foreignProjection: AidenForeignRunProjection? = null
    private var foreignTranscript: AidenLiveTranscriptBuffer? = null
    private var foreignRunJob: Job? = null
    private var foreignRunProbeJob: Job? = null
    /** Counts runs shown live, so the probe can tell that one was found. */
    private var foreignRunsPresented = 0
    private var foreignSettleJob: Job? = null
    /** When the attach replay of [foreignSettleRunId] is presented even if it never goes quiet. */
    private var foreignSettleDeadlineNanos: Long? = null
    private var foreignSettleRunId: String? = null
    /** Bounded transcript recovery after a foreign run ended but its re-read failed. */
    private var foreignReconcileJob: Job? = null
    /** Bumped for each turn the roster announces; a lookup that saw it change looks again. */
    private var foreignRunTurnSignal = 0L
    /** Whether the newest announced turn earns a lookup's not-found retry. */
    private var foreignRunTurnRetry = false
    /** Transcript reads reserved after this write token were issued once the foreign run had ended. */
    private var foreignRunEndedWriteToken = 0L
    /** The last terminal replay already sent through durable transcript reconciliation. */
    private var foreignRunAccountedRunId: String? = null

    private fun foreignRunAccess(capability: AidenRemoteCapability): Boolean {
        val installation = installationForProgress() ?: return false
        val currentChat = _chat.value ?: return false
        if (coordinator.serverInfo.value?.supportsPhoneRunControl != true) return false
        if (!installation.hasNegotiatedAccess(capability)) return false
        if (currentChat.botId == null) return true
        // Bot chats also need Bot read access, and Bot write access to control.
        return installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_READ) &&
            (capability == AidenRemoteCapability.RUNS_OBSERVE ||
                installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_WRITE))
    }

    /** A run this phone did not start is on screen and may be stopped or answered. */
    private val canControlForeignRun: Boolean
        get() = foreignRunId != null && activeStreamId == null &&
            coordinator.connectionState.value == AidenConnectionState.CONNECTED &&
            _streamState.value?.isTerminal == false &&
            foreignRunAccess(AidenRemoteCapability.RUNS_CONTROL)

    /** Stop is offered for this phone's own run and for a foreign run it may control. */
    val canStopCurrentRun: Boolean
        get() = canControlCurrentRun || canControlForeignRun

    /** Attaches to the chat's current run when this phone is not running its own. */
    private fun startForeignRunObservation(retryNotFound: Boolean = false) {
        if (foreignRunJob?.isActive == true || activeStreamId != null || _isStarting.value) return
        if (!foreignRunAccess(AidenRemoteCapability.RUNS_OBSERVE)) return
        val client = activeClient() ?: return
        foreignSettleDeadlineNanos = null
        foreignRunJob = viewModelScope.launch {
            var retry = retryNotFound
            while (true) {
                val signal = foreignRunTurnSignal
                observeForeignRun(client, retry)
                // A turn announced while this lookup was out may have registered
                // after it was answered, so look for it again.
                if (foreignRunTurnSignal == signal || !progressForeground || activeStreamId != null ||
                    _isStarting.value || activeClient() !== client
                ) break
                retry = foreignRunTurnRetry
                foreignSettleDeadlineNanos = null
            }
        }
    }

    private fun announceForeignRunTurn(retryNotFound: Boolean) {
        foreignRunTurnSignal += 1
        foreignRunTurnRetry = retryNotFound
        if (progressForeground) startForeignRunObservation(retryNotFound)
    }

    /**
     * Without roster access nothing announces a new turn, so while the chat is
     * on screen look for a current run on a backoff. Following a run (this
     * phone's or another's) restarts the backoff once it ends.
     */
    private fun startForeignRunProbe() {
        if (!progressForeground || canReadAgentRoster || foreignRunProbeJob?.isActive == true) return
        foreignRunProbeJob = viewModelScope.launch {
            var attempt = 0
            while (progressForeground && !canReadAgentRoster) {
                // Count from the end of any lookup in flight, such as the one made on opening.
                val presentedBeforeWait = foreignRunsPresented
                foreignRunJob?.join()
                if (foreignRunsPresented != presentedBeforeWait) attempt = 0
                foreignRunAttach.pause(foreignRunAttach.probeDelayMillis(attempt))
                if (!progressForeground || canReadAgentRoster) break
                if (activeStreamId != null || _isStarting.value || foreignRunId != null ||
                    foreignRunJob?.isActive == true
                ) {
                    attempt = 0
                    continue
                }
                val presentedBefore = foreignRunsPresented
                startForeignRunObservation()
                foreignRunJob?.join()
                attempt = if (foreignRunsPresented != presentedBefore) 0 else attempt + 1
            }
        }
    }

    /** The detail is open and run access or the chat just became known: attach if a run is live. */
    private fun retryForeignRunObservation() {
        if (progressForeground) startForeignRunObservation()
    }

    private suspend fun observeForeignRun(client: AidenRemoteClient, retryNotFound: Boolean) {
        var projection: AidenForeignRunProjection? = null
        var transcript: AidenLiveTranscriptBuffer? = null
        var reconnects = 0
        var notFoundRetries = if (retryNotFound) 1 else 0
        try {
            while (coroutineContext.isActive) {
                if (activeClient() !== client || activeStreamId != null || _isStarting.value) return
                val attached = projection
                val feed = if (attached == null) client.currentRunEvents(chatId)
                else client.runEvents(attached.runId, after = attached.lastSequence)
                try {
                    feed.collect { event ->
                        // This phone's own run (or a new send) owns the live state.
                        if (activeClient() !== client || activeStreamId != null || _isStarting.value) {
                            throw ForeignRunSuperseded()
                        }
                        val current = projection ?: AidenForeignRunProjection(event.runId).also { projection = it }
                        val buffer = transcript ?: run {
                            lateinit var created: AidenLiveTranscriptBuffer
                            created = AidenLiveTranscriptBuffer(viewModelScope) { text, reasoning ->
                                // A delayed frame must never publish into a new local or foreign owner.
                                if (foreignTranscript === created && foreignProjection === current &&
                                    foreignRunId == current.runId && activeStreamId == null && !_isStarting.value
                                ) {
                                    liveReveal.submit(text)
                                    _reasoning.value = reasoning
                                }
                            }
                            transcript = created
                            foreignTranscript = created
                            created
                        }
                        val previousSequence = current.lastSequence
                        val effects = current.apply(event)
                        val accepted = current.lastSequence != previousSequence || effects.isNotEmpty()
                        // A connected socket or duplicate frame is not progress. Count
                        // only a frame accepted by this run's projection.
                        if (event.runId == current.runId && accepted) reconnects = 0
                        if (!accepted || event.runId != current.runId) return@collect
                        val outputDelta = effects.singleOrNull()
                        when (outputDelta) {
                            is AidenForeignRunProjection.Effect.TextAppended -> buffer.appendText(outputDelta.text)
                            is AidenForeignRunProjection.Effect.ReasoningAppended -> buffer.appendReasoning(outputDelta.text)
                            else -> {
                                // Controls and terminal state see every accepted byte first.
                                if (event.kind is AidenRemoteRunEvent.Kind.Snapshot) {
                                    buffer.reset()
                                    buffer.appendText(event.kind.snapshot.replyText.orEmpty())
                                    buffer.appendReasoning(event.kind.snapshot.replyReasoning.orEmpty())
                                }
                                buffer.flush()
                                if (foreignProjection === current) liveReveal.flush()
                            }
                        }
                        handleForeignRunEffects(current, effects, buffer, outputDelta is AidenForeignRunProjection.Effect.TextAppended ||
                            outputDelta is AidenForeignRunProjection.Effect.ReasoningAppended)
                    }
                } catch (error: ForeignRunSuperseded) {
                    clearForeignRunPresentation()
                    return
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    if (isProgressCredentialRevoked(error)) {
                        // Revoking the device closes its feeds and forgets the Mac.
                        clearForeignRunPresentation()
                        if (coordinator.installationStore.activeInstallation?.instanceId == instanceId) {
                            coordinator.removeInstallation(instanceId)
                        }
                        return
                    }
                    val server = error as? sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException.Server
                    if (server?.statusCode == 404 && projection == null && notFoundRetries > 0) {
                        // The turn was announced before its run was registered.
                        notFoundRetries -= 1
                        foreignRunAttach.pause(foreignRunAttach.notFoundRetryMillis)
                        continue
                    }
                    if (server != null && server.statusCode in setOf(403, 404, 410)) {
                        // No current run, the run is gone, or access was withdrawn.
                        finishForeignRun()
                        return
                    }
                }
                if (projection?.isEnded == true) return
                if (activeClient() !== client || activeStreamId != null || _isStarting.value) return
                reconnects += 1
                if (reconnects > MAX_FOREIGN_RUN_RECONNECTS) {
                    finishForeignRun()
                    return
                }
                delay(progressRetryDelay(reconnects))
            }
        } finally {
            discardForeignTranscript(transcript)
            if (foreignRunJob?.isActive != true) foreignRunJob = null
        }
    }

    private suspend fun handleForeignRunEffects(
        projection: AidenForeignRunProjection,
        effects: List<AidenForeignRunProjection.Effect>,
        transcript: AidenLiveTranscriptBuffer,
        outputDelta: Boolean
    ) {
        if (foreignRunId == null) {
            // Settle first: attaching replays the run's retained journal. Only a
            // run still open once the replay goes quiet is shown as live; one
            // that already ended is history, and its replayed resolutions are
            // not news. A run that keeps generating never goes quiet, so the
            // settle is also bounded from the first event it sees.
            foreignSettleJob?.cancel()
            if (projection.isEnded) {
                foreignSettleDeadlineNanos = null
                if (foreignRunAccountedRunId != projection.runId) {
                    foreignRunAccountedRunId = projection.runId
                    finishForeignRun(projection)
                }
                return
            }
            val now = System.nanoTime()
            val deadline = foreignSettleDeadlineNanos?.takeIf { foreignSettleRunId == projection.runId }
                ?: (now + FOREIGN_RUN_MAX_SETTLE_MILLIS * 1_000_000).also {
                    foreignSettleDeadlineNanos = it
                    foreignSettleRunId = projection.runId
                }
            val wait = minOf(FOREIGN_RUN_SETTLE_MILLIS, ((deadline - now) / 1_000_000).coerceAtLeast(0))
            foreignSettleJob = viewModelScope.launch {
                delay(wait)
                if (projection.isEnded || foreignRunId != null || activeStreamId != null || _isStarting.value) {
                    return@launch
                }
                foreignSettleDeadlineNanos = null
                foreignReconcileJob?.cancel()
                foreignReconcileJob = null
                foreignRunId = projection.runId
                _answeredApproval.value = null
                foreignRunsPresented += 1
                foreignProjection = projection
                transcript.publishCurrent()
                liveReveal.flush()
                presentForeignRun(projection)
            }
            return
        }
        if (outputDelta) _streamState.value = projection.state
        else presentForeignRun(projection)
        for (effect in effects) {
            when (effect) {
                is AidenForeignRunProjection.Effect.AnsweredElsewhere -> showRunInputReceipt(effect.resolution.notice)
                AidenForeignRunProjection.Effect.Reconcile -> reconcileChat()
                is AidenForeignRunProjection.Effect.Ended -> finishForeignRun()
                else -> Unit
            }
        }
    }

    private fun presentForeignRun(projection: AidenForeignRunProjection) {
        val canControl = foreignRunAccess(AidenRemoteCapability.RUNS_CONTROL)
        val capabilities = approvalCapabilities()
        _streamState.value = projection.state
        _tools.value = projection.tools
        _activityTimeline.value = projection.timeline
        projection.timeline?.let { timeline ->
            _imageArrivalRevealGenerationIds.update {
                AidenImageGenerationPlaceholderState.armedArrivalReveals(it, timeline)
            }
        }
        _pendingApproval.value = projection.pendingApproval?.let { approval ->
            val isAutomation = AidenApprovalPresentation.isAutomation(approval.toolName)
            val hasWrite = !isAutomation || capabilities.canWriteSchedules
            AidenPendingApproval(
                id = approval.approvalId,
                summary = approval.summary,
                toolName = approval.toolName,
                // Run approvals carry no expiry; the Mac resolves or cancels them.
                expiresAt = FOREIGN_PROMPT_EXPIRY,
                canRespond = canControl,
                hasRequiredWriteCapability = hasWrite,
                hostCanAllow = approval.canAllow,
                canAllow = canControl && approval.canAllow && hasWrite,
                scopes = approval.scopes ?: listOf(AidenApprovalScope.ONCE),
                schedule = AidenApprovalSchedule.forTool(approval.toolName, approval.schedule),
                card = approval.card?.let {
                    when {
                        canControl && approval.canAllow && hasWrite -> it
                        // Deny stays answerable; only the allows go, saying why.
                        canControl && !hasWrite -> it.denyOnly(AidenApprovalCard.SCHEDULE_WRITE_REQUIRED)
                        else -> it.denyOnly()
                    }
                }
            )
        }
        _pendingQuestion.value = projection.pendingQuestion?.let { question ->
            AidenPendingQuestion(
                id = question.promptId,
                questions = question.questions,
                expiresAt = question.expiresAt ?: FOREIGN_PROMPT_EXPIRY,
                canRespond = canControl
            )
        }
    }

    /** The run ended (or can no longer be followed): re-read the transcript and
     * leave the terminal state for the live notification. */
    private suspend fun finishForeignRun(endedProjection: AidenForeignRunProjection? = foreignProjection) {
        foreignSettleJob?.cancel()
        val projection = endedProjection ?: return
        val wasPresented = foreignProjection != null
        // The run is over, so a word the gate was holding back is complete.
        if (wasPresented) {
            foreignTranscript?.flush()
            liveReveal.flush()
        }
        discardForeignTranscript()
        foreignRunId = null
        foreignProjection = null
        _answeredApproval.value = null
        foreignRunAccountedRunId = projection.runId
        val client = activeClient()
        foreignRunEndedWriteToken = chatCache.reserveChatWrite()
        val reconciled = reconcileChat()
        if (activeStreamId != null || _isStarting.value) return
        if (!wasPresented) {
            if (!reconciled && client != null) scheduleForeignRunReconciliation(client)
            return
        }
        _pendingApproval.value = null
        _pendingQuestion.value = null
        _streamState.value = if (projection.state.isTerminal) projection.state else AidenStreamState.INTERRUPTED
        if (reconciled) {
            clearForeignLiveOutput()
        } else if (client != null) {
            // Keep the response the user was watching until the transcript that
            // holds it is accepted. Only the chat is re-read; nothing is resent.
            scheduleForeignRunReconciliation(client)
        }
    }

    private fun clearForeignLiveOutput() {
        liveReveal.reset()
        _reasoning.value = ""
        _tools.value = emptyList()
        _activityTimeline.value = null
    }

    private fun scheduleForeignRunReconciliation(client: AidenRemoteClient) {
        if (foreignReconcileJob?.isActive == true) return
        foreignReconcileJob = viewModelScope.launch {
            // A send, this phone's own stream, a newly presented foreign run or a
            // removed pairing owns the live state from then on.
            fun fenced() = activeClient() !== client || activeStreamId != null || _isStarting.value ||
                foreignRunId != null
            for (attempt in 0 until MAX_FOREIGN_RUN_RECONCILE_ATTEMPTS) {
                delay(AidenTerminalReconciliation.retryDelayMilliseconds(attempt))
                if (fenced()) return@launch
                transcriptGeneration++
                if (reconcileChat()) {
                    if (!fenced()) clearForeignLiveOutput()
                    return@launch
                }
            }
        }
    }

    private fun clearForeignRunPresentation() {
        foreignSettleJob?.cancel()
        // An ended run still awaiting its transcript is presented too.
        val wasPresented = foreignRunId != null || foreignReconcileJob?.isActive == true
        foreignReconcileJob?.cancel()
        foreignReconcileJob = null
        discardForeignTranscript()
        foreignRunId = null
        foreignProjection = null
        _answeredApproval.value = null
        if (!wasPresented || activeStreamId != null) return
        liveReveal.reset()
        _reasoning.value = ""
        _tools.value = emptyList()
        _pendingApproval.value = null
        _pendingQuestion.value = null
        _streamState.value = null
    }

    private fun discardForeignTranscript(expected: AidenLiveTranscriptBuffer? = foreignTranscript) {
        if (foreignTranscript !== expected) return
        foreignTranscript = null
        expected?.reset()
    }

    private fun handleForeignControlFailure(error: Exception, fallback: String) {
        if (isProgressCredentialRevoked(error)) {
            clearForeignRunPresentation()
            if (coordinator.installationStore.activeInstallation?.instanceId == instanceId) {
                coordinator.removeInstallation(instanceId)
            }
            return
        }
        val loser = AidenForeignRunResolution.loser(error)
        if (loser != null) {
            // First responder wins: say who answered instead of an error.
            showRunInputReceipt(loser.notice)
        } else {
            _presentedError.value = fallback
        }
    }

    private fun cancelForeignRun() {
        if (!canControlForeignRun || _isStopping.value) return
        val client = activeClient() ?: return
        val runId = foreignRunId ?: return
        _isStopping.value = true
        viewModelScope.launch {
            try {
                val result = client.cancelRun(runId)
                if (result.chatId != chatId) {
                    _presentedError.value = "Stop was not confirmed. Check the current run before trying again."
                }
                // The run feed delivers `run.ended` once the Mac stops it.
            } catch (error: Exception) {
                if (error is CancellationException) throw error
                handleForeignControlFailure(error, "Stop was not confirmed. Check the current run before trying again.")
            } finally {
                _isStopping.value = false
            }
        }
    }

    private fun respondToForeignApproval(
        decision: AidenApprovalDecision,
        approvalId: String,
        scope: AidenApprovalScope
    ) {
        if (!canControlForeignRun || _isRespondingToApproval.value || _isStopping.value) return
        val runId = foreignRunId ?: return
        val projection = foreignProjection ?: return
        val approval = _pendingApproval.value?.takeIf { it.id == approvalId } ?: return
        if (!approval.canRespond) {
            _presentedError.value = "This paired device can review approvals but cannot respond."
            return
        }
        if (decision == AidenApprovalDecision.ALLOW && !approval.canAllow) {
            _presentedError.value = if (!approval.hasRequiredWriteCapability) {
                "Schedule write access is required to approve this task."
            } else {
                "This action must be confirmed in the Aiden desktop app."
            }
            return
        }
        // A typed card (revision 61) offers exactly its buttons: only those answers go out.
        val button = approval.card?.let { it.button(decision, scope) ?: return }
        val client = activeClient() ?: return
        _isRespondingToApproval.value = true
        _answeredApproval.value = button?.let { AidenApprovalAnsweredLine(approval.id, approval.card.title, it.answered) }
        foreignTranscript?.flush()
        liveReveal.flush()
        projection.markAnsweredLocally(approvalId)
        presentForeignRun(projection)
        viewModelScope.launch {
            try {
                // Only a scope the Mac offered for this exact approval is sent.
                val requestedScope = scope.takeIf {
                    decision == AidenApprovalDecision.ALLOW && it != AidenApprovalScope.ONCE &&
                        (button != null || approval.scopes.contains(it))
                }
                client.respondToRunApproval(runId, approvalId, decision, requestedScope)
            } catch (error: Exception) {
                if (error is CancellationException) throw error
                _answeredApproval.update { line -> line?.takeUnless { it.approvalId == approvalId } }
                projection.answerUnconfirmed(approvalId)
                handleForeignControlFailure(
                    error,
                    "The approval response was not confirmed. Check the request on your computer."
                )
            } finally {
                _isRespondingToApproval.value = false
            }
        }
    }

    private fun respondToForeignQuestion(
        request: AidenQuestionRespondRequest,
        promptId: String,
        idempotencyKey: UUID
    ) {
        if (!canControlForeignRun || _isRespondingToQuestion.value || _isStopping.value) return
        val runId = foreignRunId ?: return
        val projection = foreignProjection ?: return
        val question = _pendingQuestion.value?.takeIf { it.id == promptId && it.canRespond } ?: return
        val client = activeClient() ?: return
        _isRespondingToQuestion.value = true
        foreignTranscript?.flush()
        liveReveal.flush()
        projection.markAnsweredLocally(question.id)
        presentForeignRun(projection)
        viewModelScope.launch {
            try {
                client.respondToRunQuestion(runId, question.id, request, idempotencyKey)
            } catch (error: Exception) {
                if (error is CancellationException) throw error
                projection.answerUnconfirmed(question.id)
                handleForeignControlFailure(
                    error,
                    "The question response was not confirmed. Check the prompt on your computer."
                )
            } finally {
                _isRespondingToQuestion.value = false
            }
        }
    }

    fun stop() {
        cancelTurn()
    }

    fun respondToApproval(
        decision: AidenApprovalDecision,
        approvalId: String,
        scope: AidenApprovalScope = AidenApprovalScope.ONCE
    ) {
        if (activeStreamId == null && foreignRunId != null) {
            respondToForeignApproval(decision, approvalId, scope)
            return
        }
        if (isReadOnlyPresentation || coordinator.connectionState.value != AidenConnectionState.CONNECTED ||
            _isRespondingToApproval.value || _isStopping.value) return
        val approval = _pendingApproval.value ?: return
        if (approval.id != approvalId) return
        if (!approval.expiresAt.isAfter(Instant.now())) {
            _pendingApproval.value = null
            return
        }
        val capabilities = approvalCapabilities()
        if (!capabilities.canRespond) {
            _presentedError.value = "This paired device can review approvals but cannot respond."
            refreshApprovalAccess()
            return
        }
        val canCurrentlyAllow = approval.hostCanAllow &&
                (!AidenApprovalPresentation.isAutomation(approval.toolName) || capabilities.canWriteSchedules)
        if (decision == AidenApprovalDecision.ALLOW && !canCurrentlyAllow) {
            _presentedError.value = if (AidenApprovalPresentation.isAutomation(approval.toolName)) {
                if (!capabilities.canWriteSchedules) {
                    "Schedule write access is required to approve this task."
                } else {
                    "Confirm this automation in Aiden on your paired desktop after reviewing its full access scope."
                }
            } else {
                "This action must be confirmed in the Aiden desktop app."
            }
            refreshApprovalAccess()
            return
        }
        // A typed card (revision 61) offers exactly its buttons: only those answers go out.
        val button = approval.card?.let { it.button(decision, scope) ?: return }
        val client = activeClient() ?: return
        val streamId = activeStreamId ?: return
        _isRespondingToApproval.value = true
        _answeredApproval.value = button?.let { AidenApprovalAnsweredLine(approval.id, approval.card.title, it.answered) }
        _pendingApproval.value = null
        _streamState.value = AidenStreamState.RUNNING

        viewModelScope.launch {
            try {
                // Only a scope the Mac offered for this exact approval is sent.
                val requestedScope = scope.takeIf {
                    decision == AidenApprovalDecision.ALLOW && it != AidenApprovalScope.ONCE &&
                        (button != null || approval.scopes.contains(it))
                }
                val response = client.respondToApproval(approval.id, decision, scope = requestedScope)
                if (activeClient() !== client || activeStreamId != streamId ||
                    _streamState.value?.isTerminal == true) return@launch
                if (response.approvalId != approval.id || response.decision != decision) {
                    _answeredApproval.update { line -> line?.takeUnless { it.approvalId == approval.id } }
                    _presentedError.value = "The approval response was not confirmed. Refreshing the current request from your computer."
                    if (_pendingApproval.value == null) restorePendingApproval(streamId, isFallback = true)
                }
            } catch (e: Exception) {
                // Unconfirmed: the answered line never outlives the answer, whatever else changed.
                if (e !is CancellationException) _answeredApproval.update { line -> line?.takeUnless { it.approvalId == approval.id } }
                if (e !is CancellationException && activeClient() === client && activeStreamId == streamId &&
                    _streamState.value?.isTerminal != true) {
                    _presentedError.value = "The approval response was not confirmed. Refreshing the current request from your computer."
                    // An ambiguous write may have succeeded; only the Mac can restore a card.
                    if (_pendingApproval.value == null) restorePendingApproval(streamId, isFallback = true)
                }
            } finally {
                _isRespondingToApproval.value = false
            }
        }
    }

    // Resolves the pending question prompt. A `cancelled` request dismisses
    // the whole prompt; otherwise `answers` carries one entry per addressed
    // question and unaddressed questions are recorded as skipped.
    fun respondToQuestion(
        request: AidenQuestionRespondRequest,
        promptId: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ) {
        if (activeStreamId == null && foreignRunId != null) {
            respondToForeignQuestion(request, promptId, idempotencyKey)
            return
        }
        if (isReadOnlyPresentation || coordinator.connectionState.value != AidenConnectionState.CONNECTED ||
            _isRespondingToQuestion.value || _isStopping.value) return
        val question = _pendingQuestion.value ?: return
        if (question.id != promptId || !question.canRespond) return
        if (!question.expiresAt.isAfter(Instant.now())) {
            _pendingQuestion.value = null
            // The Mac stopped waiting at expiresAt and the agent continued on
            // its own judgement; say so instead of silently dropping the answer.
            _presentedError.value = "This question expired, so Aiden continued with its best judgement. Send your answer as a message if it should change course."
            return
        }
        if (!canRespondToQuestions()) {
            _presentedError.value = "This paired device can review prompts but cannot respond."
            refreshQuestionAccess()
            return
        }
        val client = activeClient() ?: return
        val streamId = activeStreamId ?: return
        _isRespondingToQuestion.value = true
        _pendingQuestion.value = null
        if (_pendingApproval.value == null) _streamState.value = AidenStreamState.RUNNING

        viewModelScope.launch {
            try {
                val response = client.respondToQuestion(question.id, request, idempotencyKey)
                if (activeClient() !== client || activeStreamId != streamId ||
                    _streamState.value?.isTerminal == true) return@launch
                if (response.promptId != question.id) {
                    _presentedError.value = "The question response was not confirmed. Refreshing the current prompt from your computer."
                    if (_pendingQuestion.value == null) restorePendingQuestion(streamId)
                }
            } catch (e: Exception) {
                if (e !is CancellationException && activeClient() === client && activeStreamId == streamId &&
                    _streamState.value?.isTerminal != true) {
                    _presentedError.value = "The question response was not confirmed. Refreshing the current prompt from your computer."
                    // An ambiguous write may have succeeded; only the Mac can restore a card.
                    if (_pendingQuestion.value == null) restorePendingQuestion(streamId)
                }
            } finally {
                _isRespondingToQuestion.value = false
            }
        }
    }

    private fun refreshQuestionAccess() {
        val streamId = activeStreamId ?: return
        _isRespondingToQuestion.value = true
        _pendingQuestion.value = null
        if (_pendingApproval.value == null) _streamState.value = AidenStreamState.RECONCILING
        viewModelScope.launch {
            try { restorePendingQuestion(streamId) }
            finally { _isRespondingToQuestion.value = false }
        }
    }

    private fun refreshApprovalAccess() {
        val streamId = activeStreamId ?: return
        _isRespondingToApproval.value = true
        _pendingApproval.value = null
        _streamState.value = AidenStreamState.RECONCILING
        viewModelScope.launch {
            try { restorePendingApproval(streamId) }
            finally { _isRespondingToApproval.value = false }
        }
    }

    private fun approvalCapabilities(): AidenApprovalCapabilities {
        val installation = coordinator.installationStore.activeInstallation
        if (_chat.value == null || coordinator.activeInstanceId != instanceId ||
            installation?.instanceId != instanceId || installation.deviceId != deviceId
        ) {
            return AidenApprovalCapabilities(canRespond = false, canWriteSchedules = false)
        }
        return AidenApprovalCapabilities(
            canRespond = installation.hasNegotiatedAccess(AidenRemoteCapability.APPROVAL_RESPOND) &&
                (_chat.value?.botId == null ||
                    (installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_READ) &&
                     installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_WRITE))),
            canWriteSchedules = installation.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_WRITE)
        )
    }

    private suspend fun reconcileChat(): Boolean {
        if (_isStarting.value) return false
        val generation = transcriptGeneration
        val client = activeClient() ?: return false
        return try {
            val writeToken = chatCache.reserveChatWrite()
            val latest = fetchLatestTranscript(client)
            if (generation != transcriptGeneration || _isStarting.value || activeClient() !== client) return false
            if (!acceptLatestTranscript(latest, writeToken)) return false
            clearRecoveryWarning()
            true
        } catch (e: Exception) {
            if (e !is CancellationException && generation == transcriptGeneration && !_isStarting.value && activeClient() === client) {
                showRecoveryWarning(e.localizedMessage)
            }
            false
        }
    }

    /**
     * The newest transcript a refresh read. [mergeWindow] is the newest page
     * to fold into the transcript on screen when it is published; null when
     * [chat] already replaces the transcript.
     */
    private data class LatestTranscript(
        val chat: AidenChat,
        val hasOlder: Boolean,
        val mergeWindow: AidenChatMessagesWindow? = null
    )

    /**
     * Read the newest transcript. With `chat-messages-window-v1` and its
     * revision-23 metadata this is the newest page, carrying the chat's
     * current title, timestamps and model like a whole-chat read; it is folded
     * into earlier pages already on screen when it is published (or replaces
     * them when [replacing]). Without the window, or from a page that lacks
     * metadata, it is the whole chat as before.
     */
    private suspend fun fetchLatestTranscript(client: AidenRemoteClient, replacing: Boolean = false): LatestTranscript {
        if (coordinator.serverInfo.value?.supportsChatMessagesWindow != true) {
            return LatestTranscript(client.chat(chatId), hasOlder = false)
        }
        val window = client.messagesWindow(chatId, limit = AidenTranscriptWindowing.PAGE_SIZE)
        val windowChat = window.chat()?.takeIf { it.id == chatId }
            ?: return LatestTranscript(client.chat(chatId), hasOlder = false)
        if (replacing || !hasSettledTranscriptWindow) {
            return LatestTranscript(windowChat, window.hasOlder)
        }
        // Cache the page folded into what is on screen now; publication folds
        // it again into whatever is on screen by then.
        val presentation = AidenTranscriptWindowing.mergingLatest(
            window,
            _chat.value?.messages.orEmpty(),
            _hasOlderMessages.value
        )
        return LatestTranscript(windowChat.copy(messages = presentation.messages), presentation.hasOlder, window)
    }

    private suspend fun acceptLatestTranscript(
        latest: LatestTranscript,
        writeToken: Long,
        scheduleTitleRefresh: Boolean = true
    ): Boolean {
        var hasOlder = latest.hasOlder
        val accepted = acceptRemoteChat(latest.chat, writeToken, scheduleTitleRefresh) { admitted ->
            // Merge against the transcript on screen now, not when the read
            // began: an earlier page loaded while the cache write was pending
            // stays in front of the newest page.
            val window = latest.mergeWindow
            if (window == null || admitted.revision != window.revision) return@acceptRemoteChat admitted
            val presentation = AidenTranscriptWindowing.mergingLatest(
                window,
                _chat.value?.messages.orEmpty(),
                _hasOlderMessages.value
            )
            hasOlder = presentation.hasOlder
            admitted.copy(messages = presentation.messages)
        }
        if (!accepted) return false
        _hasOlderMessages.value = hasOlder
        hasSettledTranscriptWindow = true
        return true
    }

    /**
     * Page back one window from the oldest message on screen. If the Mac no
     * longer has that message (`revision_conflict`), reload from the newest.
     */
    fun loadEarlierMessages() {
        if (isReadOnlyPresentation || !_hasOlderMessages.value || _isLoadingEarlierMessages.value) return
        if (coordinator.serverInfo.value?.supportsChatMessagesWindow != true) return
        val client = activeClient() ?: return
        val cursor = AidenTranscriptWindowing.earlierCursor(_chat.value?.messages.orEmpty()) ?: return
        _isLoadingEarlierMessages.value = true
        viewModelScope.launch {
            try {
                val page = client.messagesWindow(chatId, before = cursor, limit = AidenTranscriptWindowing.PAGE_SIZE)
                val current = _chat.value ?: return@launch
                // A reload that replaced the transcript meanwhile owns the screen.
                if (activeClient() !== client || AidenTranscriptWindowing.earlierCursor(current.messages) != cursor) return@launch
                val presentation = AidenTranscriptWindowing.prepending(page, current.messages)
                _chat.value = current.copy(messages = presentation.messages)
                _hasOlderMessages.value = presentation.hasOlder
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (activeClient() !== client) return@launch
                val serverError = e as? sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException.Server
                if (serverError?.body?.code == sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode.REVISION_CONFLICT) {
                    reloadLatestTranscriptWindow(client)
                } else {
                    _presentedError.value = e.localizedMessage
                }
            } finally {
                _isLoadingEarlierMessages.value = false
            }
        }
    }

    private suspend fun reloadLatestTranscriptWindow(client: AidenRemoteClient) {
        if (_isStarting.value) return
        val generation = transcriptGeneration
        try {
            val writeToken = chatCache.reserveChatWrite()
            val latest = fetchLatestTranscript(client, replacing = true)
            if (generation != transcriptGeneration || _isStarting.value || activeClient() !== client) return
            acceptLatestTranscript(latest, writeToken)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (activeClient() === client) _presentedError.value = e.localizedMessage
        }
    }

    private suspend fun acceptRemoteChat(
        remote: AidenChat,
        writeToken: Long,
        scheduleTitleRefresh: Boolean = true,
        beforePublishing: (AidenChat) -> AidenChat = { it }
    ): Boolean {
        if (_isStarting.value) return false
        val generation = transcriptGeneration
        val client = activeClient()
        val admitted = if (instanceId.isNotEmpty()) {
            // Admission is recorded before disk IO. A failed write must not lose the
            // winner or allow an older request in another presentation to replace it.
            withContext(ioDispatcher) {
                runCatching { chatCache.saveChat(remote, instanceId, writeToken) }
                chatCache.admittedChat(instanceId, chatId)
            }
        } else remote
        if (admitted == null) return false
        // A send or newer reconcile may have started while the cache was on disk.
        if (_isStarting.value || generation != transcriptGeneration || activeClient() !== client) return false
        val presented = beforePublishing(admitted)
        _chat.value = presented
        // Any accepted read that already holds the ended run's reply, such as
        // a title refresh, retires its live card in this same step.
        val ended = endedReply
        if (ended != null && ended.streamId == activeStreamId && ended.isIn(presented.messages)) {
            clearRecoveryWarning()
            clearFinishedStream(ended.streamId)
        }
        // Likewise a read issued after a foreign run ended holds its reply, so
        // the recovery keeping that run's response on screen can stand down.
        val recovery = foreignReconcileJob
        if (recovery?.isActive == true && writeToken > foreignRunEndedWriteToken &&
            foreignRunId == null && activeStreamId == null
        ) {
            if (recovery !== currentCoroutineContext()[Job]) recovery.cancel()
            foreignReconcileJob = null
            clearRecoveryWarning()
            clearForeignLiveOutput()
        }
        resolveModelSelection()
        if (scheduleTitleRefresh && presented.isTitlePending) {
            schedulePendingTitleRefresh()
        }
        reportChatViewed(presented)
        scheduleVisualSnapshotRefresh()
        return true
    }

    private fun canRefreshForVisualSnapshots(): Boolean =
        activeStreamId == null && !_isStarting.value && foreignRunId == null

    /**
     * After a transcript is published, re-read it a few times while the
     * newest reply still has visuals without a usable snapshot: the Mac
     * stores snapshots after the reply settles and sends no signal when they
     * land. Tries are counted per reply, so later reads never extend them.
     */
    private fun scheduleVisualSnapshotRefresh() {
        if (visualSnapshotRefreshJob?.isActive == true || !canRefreshForVisualSnapshots()) return
        val watched = visualSnapshotRefresh.watchedMessage(_chat.value?.messages.orEmpty()) ?: return
        if (watched.id != visualSnapshotRefreshMessageId) {
            visualSnapshotRefreshMessageId = watched.id
            visualSnapshotRefreshAttempt = 0
        }
        if (visualSnapshotRefresh.nextDelayMillis(watched, visualSnapshotRefreshAttempt, clock()) == null) return
        visualSnapshotRefreshJob = viewModelScope.launch {
            while (true) {
                val message = visualSnapshotRefresh.watchedMessage(_chat.value?.messages.orEmpty())
                if (message?.id != visualSnapshotRefreshMessageId) return@launch
                val delayMs = visualSnapshotRefresh.nextDelayMillis(message, visualSnapshotRefreshAttempt, clock())
                    ?: return@launch
                delay(delayMs)
                if (!canRefreshForVisualSnapshots()) return@launch
                visualSnapshotRefreshAttempt++
                refreshTranscriptQuietly()
            }
        }
    }

    /**
     * The ordinary newest-transcript read, admitted through the same revision
     * and generation fences, without surfacing a failure: a missed background
     * re-read only leaves the fallback on screen.
     */
    private suspend fun refreshTranscriptQuietly() {
        if (_isStarting.value) return
        val generation = transcriptGeneration
        val client = activeClient() ?: return
        try {
            val writeToken = chatCache.reserveChatWrite()
            val latest = fetchLatestTranscript(client)
            if (generation != transcriptGeneration || _isStarting.value || activeClient() !== client) return
            acceptLatestTranscript(latest, writeToken)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
        }
    }

    private fun cancelVisualSnapshotRefresh() {
        visualSnapshotRefreshJob?.cancel()
        visualSnapshotRefreshJob = null
    }

    /** Last chat revision reported read, so repeated reconciles send one report. */
    private var reportedReadRevision: String? = null

    /**
     * Tell the Mac the user viewed this chat so its unread marker clears on
     * every surface. Best effort: a failed report only leaves a stale dot.
     */
    private fun reportChatViewed(chat: AidenChat) {
        if (!isChatForegrounded || chat.isBotChat || isReadOnlyPresentation ||
            coordinator.serverInfo.value?.supportsChatReadState != true ||
            reportedReadRevision == chat.revision
        ) return
        val client = activeClient() ?: return
        val throughMessageId = chat.lastViewedMessageId ?: return
        reportedReadRevision = chat.revision
        viewModelScope.launch {
            try {
                client.markChatRead(chat.id, throughMessageId)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (reportedReadRevision == chat.revision) reportedReadRevision = null
            }
        }
    }

    private fun schedulePendingTitleRefresh() {
        if (titleRefreshJob != null && titleRefreshJob!!.isActive) return
        titleRefreshJob = viewModelScope.launch {
            val client = activeClient() ?: return@launch
            for (delayMs in AidenChatTitleReconciliation.retryMilliseconds) {
                try {
                    titleRefreshDelay(delayMs)
                    if (_isStarting.value) continue
                    val generation = transcriptGeneration
                    val writeToken = chatCache.reserveChatWrite()
                    val remote = client.chat(chatId)
                    if (generation != transcriptGeneration || _isStarting.value || activeClient() !== client) continue
                    // A whole-chat read carries the title and every message.
                    acceptLatestTranscript(LatestTranscript(remote, hasOlder = false), writeToken, scheduleTitleRefresh = false)
                    if (_chat.value?.isTitlePending == false) return@launch
                } catch (e: Exception) {
                    if (e is CancellationException) return@launch
                }
            }
        }
    }

    private suspend fun finishStream(expectedStreamId: String) {
        if (activeStreamId != expectedStreamId) return
        transcriptGeneration++
        if (!reconcileChat()) {
            scheduleTerminalReconciliation(expectedStreamId)
            return
        }
        clearFinishedStream(expectedStreamId)
    }

    private fun clearFinishedStream(expectedStreamId: String) {
        if (activeStreamId == expectedStreamId) {
            transcriptGeneration++
            activeStreamId = null
            endedReply = null
            streamStartMessageIds = emptySet()
            networkWaitStreamId = null
            _isWaitingForNetwork.value = false
            liveTranscript.reset()
            _tools.value = emptyList()
            _activityTimeline.value = null
            _pendingApproval.value = null
            if (instanceId.isNotEmpty()) {
                chatCache.removeActiveStream(instanceId, chatId, ifStreamId = expectedStreamId)
            }
            // The terminal transcript was published while the stream still owned
            // the chat, so the snapshot refresh could not arm then; arm it now.
            scheduleVisualSnapshotRefresh()
        }
    }

    private suspend fun reconcileMissingStream(stream: AidenChatCache.ActiveStream): Boolean {
        if (activeStreamId != stream.streamId) return false
        transcriptGeneration++
        if (!reconcileChat()) return false
        if (activeStreamId != stream.streamId) return false
        val currentChat = _chat.value ?: return false
        when (AidenMissingStreamResolution.resolve(currentChat.messages)) {
            AidenMissingStreamResolutionState.CANCELLED -> _streamState.value = AidenStreamState.CANCELLED
            AidenMissingStreamResolutionState.FAILED -> _streamState.value = AidenStreamState.ERROR
            AidenMissingStreamResolutionState.COMPLETE -> _streamState.value = AidenStreamState.DONE
            AidenMissingStreamResolutionState.INTERRUPTED -> _streamState.value = AidenStreamState.INTERRUPTED
        }
        clearFinishedStream(stream.streamId)
        return true
    }

    private fun scheduleTerminalReconciliation(expectedStreamId: String) {
        if (terminalReconciliationJob != null && terminalReconciliationJob!!.isActive) return
        terminalReconciliationJob = viewModelScope.launch {
            var attempt = 0
            while (activeStreamId == expectedStreamId) {
                try {
                    val delayMs = AidenTerminalReconciliation.retryDelayMilliseconds(attempt)
                    delay(delayMs)
                    if (activeStreamId != expectedStreamId) return@launch
                    transcriptGeneration++
                    if (reconcileChat()) {
                        clearFinishedStream(expectedStreamId)
                        return@launch
                    }
                } catch (e: Exception) {
                    if (e is CancellationException) return@launch
                }
                attempt++
            }
        }
    }

    // Compatibility sendTurn
    fun sendTurn(text: String, thinkingLevel: String? = null, attachmentIds: List<String>? = null) {
        updateDraft(text)
        send()
    }

    companion object {
        private const val MAX_AGENT_ROSTER_HISTORY = 8
        /**
         * A send the Mac refused with a retryable 429 is sent again on its own after the server's
         * delay, this many times in a row before Retry is left to the person.
         */
        const val MAX_RATE_LIMITED_SEND_RETRIES = 3
        /** A foreign run feed is resumed at most this many times in a row. */
        private const val MAX_FOREIGN_RUN_RECONNECTS = 3
        /** Quiet period that ends the attach replay before a run is shown live. */
        private const val FOREIGN_RUN_SETTLE_MILLIS = 400L
        /** Upper bound on the settle, so a run that keeps generating is still shown live. */
        private const val FOREIGN_RUN_MAX_SETTLE_MILLIS = 1_200L
        /** Transcript re-reads after a foreign run ended but its first re-read failed. */
        private const val MAX_FOREIGN_RUN_RECONCILE_ATTEMPTS = 6
        /** Run approvals and most run questions carry no expiry on the wire. */
        private val FOREIGN_PROMPT_EXPIRY: Instant = Instant.parse("9999-12-31T23:59:59Z")
        /** Ongoing-notification cadence; terminal and approval states skip it. */
        private const val LIVE_NOTIFICATION_PERIOD_MILLIS = 1_000L
        /** Backoff while a fork summary is pending; the last step repeats. */
        private val FORK_SUMMARY_POLL_MILLIS = longArrayOf(1_500L, 2_000L, 3_000L, 5_000L)

        fun factory(
            chatId: String,
            coordinator: AidenRemoteCoordinator,
            chatCache: AidenChatCache,
            draftStore: AidenChatDraftStore,
            liveNotificationManager: AidenRemoteLiveNotificationManager? = null,
            networkAvailability: AidenNetworkAvailability = AidenNetworkAvailability.AlwaysAvailable
        ): ViewModelProvider.Factory = object : ViewModelProvider.Factory {
            @Suppress("UNCHECKED_CAST")
            override fun <T : ViewModel> create(modelClass: Class<T>): T {
                return AidenChatViewModel(
                    chatId,
                    coordinator,
                    chatCache,
                    draftStore,
                    liveNotificationManager = liveNotificationManager,
                    networkAvailability = networkAvailability
                ) as T
            }
        }
    }
}

/**
 * Only single-question prompts from a phone-initiated stream may attach notification
 * Quick Reply, matching `main/services/push/push-events.ts` so multi-question prompts
 * are never prematurely closed after answering only question 0.
 */
internal fun aidenSingleQuestionQuickReplyId(
    phoneStreamId: String?,
    pendingQuestion: AidenPendingQuestion?
): String? = if (phoneStreamId != null && pendingQuestion != null && pendingQuestion.questions.size == 1) {
    pendingQuestion.id
} else {
    null
}

/** The notice under a send the phone could not settle on its own, as the chat screen shows it. */
internal fun aidenSendRecoveryMessage(
    sendRecoveryError: String?,
    pendingSend: AidenChatDraftStore.PendingSend?,
    isWaitingToRetryRateLimitedSend: Boolean,
    isPendingSendRefusedBecauseBusy: Boolean
): String = sendRecoveryError ?: when {
    isWaitingToRetryRateLimitedSend -> "Aiden Agent is busy. Your message will be sent again in a moment."
    isPendingSendRefusedBecauseBusy && pendingSend?.canRetry() == true ->
        "Aiden Agent is still busy. Your message wasn’t sent; try again in a moment."
    pendingSend?.canRetry() == true -> "Couldn’t confirm delivery. Retry uses the same saved request within its safe retry window."
    else -> "Couldn’t confirm delivery. The retry window has ended. Check the conversation on your desktop before sending another message."
}
