package sbtbiswas.AidenOnTheGo.features.chat

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.provider.OpenableColumns
import androidx.annotation.StringRes
import androidx.core.net.toUri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.*
import androidx.compose.animation.core.*
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.CallSplit
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.*
import androidx.compose.material.icons.outlined.GraphicEq
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.zIndex
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.ensureActive
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.features.remote.AidenAttachmentPreparation
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotDeleteDialog
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotDeleter
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotFilesSheet
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotChatPlaceholder
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotDeleteAvailable
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotStreamAvatarTarget
import sbtbiswas.AidenOnTheGo.features.bots.rememberAidenBotAvatarState
import sbtbiswas.AidenOnTheGo.features.bots.rememberAidenBotChatIdentity
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceEntryPill
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenCanOfferLiveVoice
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenIsCommittedDestination
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.networking.AidenNetworkAvailability
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.config.AidenVoiceInputStore
import sbtbiswas.AidenOnTheGo.features.shared.AidenModelRoute
import sbtbiswas.AidenOnTheGo.features.shared.AidenProviderIcon
import sbtbiswas.AidenOnTheGo.features.shared.aidenModelDisplayLabel
import sbtbiswas.AidenOnTheGo.features.shared.activitymarks.AidenActivityMark
import sbtbiswas.AidenOnTheGo.features.shared.activitymarks.AidenActivityMarkKind
import sbtbiswas.AidenOnTheGo.features.shared.activitymarks.aidenActivityMarkForTool
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenChatDraftStore
import sbtbiswas.AidenOnTheGo.notifications.AidenRemoteLiveNotificationManager
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.exponentialVerticalScrim
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.io.File
import kotlin.math.abs
import kotlin.math.hypot
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.simulators.AidenSimulatorDeviceButton
import sbtbiswas.AidenOnTheGo.features.simulators.AidenSimulatorViewer
import sbtbiswas.AidenOnTheGo.features.simulators.AidenSimulatorsViewModel

enum class MessageClusterPosition {
    SINGLE, FIRST, MIDDLE, LAST
}

/** A picked content URI with the metadata the composer card needs before preparation runs. */
private data class AidenPickedUri(val uri: Uri, val name: String, val isImage: Boolean)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenChatDetailScreen(
    chatId: String,
    coordinator: AidenRemoteCoordinator,
    chatCache: AidenChatCache,
    draftStore: AidenChatDraftStore,
    voiceInputStore: AidenVoiceInputStore,
    liveNotificationManager: AidenRemoteLiveNotificationManager? = null,
    networkAvailability: AidenNetworkAvailability = AidenNetworkAvailability.AlwaysAvailable,
    startVoiceOnOpen: Boolean = false,
    onNavigateToChat: (String) -> Unit = {},
    onNavigateToBotProfile: (String) -> Unit = {},
    botDeleter: AidenBotDeleter? = null,
    /** Opens the workspace's Git review; `opensCommit` opens its commit sheet once the review is fresh. */
    onNavigateToGit: ((workspaceId: String, opensCommit: Boolean) -> Unit)? = null,
    onNavigateBack: () -> Unit,
    catchUpRemaining: Int? = null,
    onCatchUpNext: (() -> Unit)? = null,
    onCatchUpExit: (() -> Unit)? = null,
    onStartLiveVoice: (() -> Unit)? = null,
    onOpenWorkspaceFiles: (() -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val resources = LocalResources.current
    val reduceMotion = aidenReduceMotion()
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val focusManager = LocalFocusManager.current
    val keyboardController = LocalSoftwareKeyboardController.current
    val haptics = LocalHapticFeedback.current
    val uriHandler = LocalUriHandler.current

    val viewModel: AidenChatViewModel = viewModel(
        key = "chat:${coordinator.activeInstanceId}:${coordinator.installationStore.activeInstallation?.deviceId}:$chatId",
        factory = AidenChatViewModel.factory(
            chatId,
            coordinator,
            chatCache,
            draftStore,
            liveNotificationManager,
            networkAvailability
        )
    )

    // Shared simulators (contract revision 26): the device button and viewer.
    val simulators: AidenSimulatorsViewModel = viewModel(
        key = "simulators:${coordinator.activeInstanceId}:${coordinator.installationStore.activeInstallation?.deviceId}:$chatId",
        factory = AidenSimulatorsViewModel.factory(chatId, coordinator)
    )
    val simulatorDevices by simulators.chatDevices.collectAsStateWithLifecycle()

    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val chat by viewModel.chat.collectAsStateWithLifecycle()
    var workspaceFileReference by remember(chatId) { mutableStateOf<String?>(null) }
    val streamState by viewModel.streamState.collectAsStateWithLifecycle()
    val hasActiveStream by viewModel.hasActiveStream.collectAsStateWithLifecycle()
    val isStreaming = streamState != null && !streamState!!.isTerminal
    // Read through derivedStateOf so tokens never recompose the screen.
    val liveTextState = viewModel.liveText.collectAsStateWithLifecycle()
    val liveReasoningState = viewModel.reasoning.collectAsStateWithLifecycle()
    val liveToolsState = viewModel.tools.collectAsStateWithLifecycle()
    val hasLiveOutput by remember {
        derivedStateOf {
            liveTextState.value.isNotEmpty() || liveReasoningState.value.isNotEmpty() || liveToolsState.value.isNotEmpty()
        }
    }
    val showsLiveCard = AidenChatScroll.showsLiveCard(streamState, hasLiveOutput)
    val pendingApproval by viewModel.pendingApproval.collectAsStateWithLifecycle()
    val answeredApproval by viewModel.answeredApproval.collectAsStateWithLifecycle()
    val isStopping by viewModel.isStopping.collectAsStateWithLifecycle()
    // isStopping clears once the cancel request returns, often before the turn ends, so the
    // avatar remembers the stop until the next turn starts and lets the stopped turn end quietly.
    var stopRequestedThisTurn by remember(chatId) { mutableStateOf(false) }
    LaunchedEffect(isStopping) { if (isStopping) stopRequestedThisTurn = true }
    LaunchedEffect(isStreaming) { if (isStreaming && !isStopping) stopRequestedThisTurn = false }
    val isSubmittingRunInput by viewModel.isSubmittingRunInput.collectAsStateWithLifecycle()
    val runInputMode by viewModel.runInputMode.collectAsStateWithLifecycle()
    val runInputReceipt by viewModel.runInputReceipt.collectAsStateWithLifecycle()
    val isRespondingToApproval by viewModel.isRespondingToApproval.collectAsStateWithLifecycle()
    val pendingQuestion by viewModel.pendingQuestion.collectAsStateWithLifecycle()
    val imageArrivalRevealIds by viewModel.imageArrivalRevealGenerationIds.collectAsStateWithLifecycle()
    val isRespondingToQuestion by viewModel.isRespondingToQuestion.collectAsStateWithLifecycle()
    val pendingAttachments by viewModel.pendingAttachments.collectAsStateWithLifecycle()
    val stagingAttachments by viewModel.stagingAttachments.collectAsStateWithLifecycle()
    val holdsAttachments = pendingAttachments.isNotEmpty() || stagingAttachments.isNotEmpty()
    val attachmentUploadStates by viewModel.attachmentUploadStates.collectAsStateWithLifecycle()
    val preparingAttachmentBatches by viewModel.preparingAttachmentBatches.collectAsStateWithLifecycle()
    val isUploadingAttachment by viewModel.isUploadingAttachment.collectAsStateWithLifecycle()
    val uploadProgress by viewModel.uploadProgress.collectAsStateWithLifecycle()
    val draft by viewModel.draft.collectAsStateWithLifecycle()
    val selectedSkill by viewModel.selectedSkill.collectAsStateWithLifecycle()
    val modelCatalog by viewModel.catalog.collectAsStateWithLifecycle()
    val selectedProviderId by viewModel.selectedProviderId.collectAsStateWithLifecycle()
    val selectedModelId by viewModel.selectedModelId.collectAsStateWithLifecycle()
    val selectedThinkingLevel by viewModel.selectedThinkingLevel.collectAsStateWithLifecycle()
    val composerSuggestions by viewModel.composerSuggestions.collectAsStateWithLifecycle()
    val presentedError by viewModel.presentedError.collectAsStateWithLifecycle()
    val pendingSend by viewModel.pendingSend.collectAsStateWithLifecycle()
    val sendRecoveryError by viewModel.sendRecoveryError.collectAsStateWithLifecycle()
    val isWaitingToRetryRateLimitedSend by viewModel.isWaitingToRetryRateLimitedSend.collectAsStateWithLifecycle()
    val isPendingSendRefusedBecauseBusy by viewModel.isPendingSendRefusedBecauseBusy.collectAsStateWithLifecycle()
    val isStartingSend by viewModel.isStarting.collectAsStateWithLifecycle()
    val isRetryingInput by viewModel.isSubmittingRunInput.collectAsStateWithLifecycle()
    val hasOlderMessages by viewModel.hasOlderMessages.collectAsStateWithLifecycle()
    val isLoadingEarlierMessages by viewModel.isLoadingEarlierMessages.collectAsStateWithLifecycle()
    val isLoadingTranscript by viewModel.isLoading.collectAsStateWithLifecycle()
    val voiceInputMode by voiceInputStore.mode.collectAsStateWithLifecycle()
    val taskProgress by viewModel.taskProgress.collectAsStateWithLifecycle()
    val currentAgentRoster by viewModel.agentRoster.collectAsStateWithLifecycle()
    val selectedAgentRoster by viewModel.selectedAgentRoster.collectAsStateWithLifecycle()
    val agentRosterHistory by viewModel.agentRosterHistory.collectAsStateWithLifecycle()
    val interruptingAgentIds by viewModel.interruptingAgentIds.collectAsStateWithLifecycle()
    val progressConnectionState by viewModel.progressConnectionState.collectAsStateWithLifecycle()
    // The coordinator updates /server after grant negotiation, which drives the
    // progress capability gate and makes the controls appear without a reload.
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val canReadTaskProgress = viewModel.canReadTaskProgress
    val canReadAgentRoster = viewModel.canReadAgentRoster
    val isForking by viewModel.isForking.collectAsStateWithLifecycle()
    val forkNavigation by viewModel.forkNavigation.collectAsStateWithLifecycle()
    val forkSource by viewModel.forkSource.collectAsStateWithLifecycle()
    val isUpdatingForkSummary by viewModel.isUpdatingForkSummary.collectAsStateWithLifecycle()
    var forkWithSummaryMessageId by remember(chatId) { mutableStateOf<String?>(null) }
    // Revision 64: a chat whose folder is gone may continue in a new chat in another workspace.
    val continueInNewChatOffer by viewModel.continueInNewChatOffer.collectAsStateWithLifecycle()
    var showsContinueInNewChatPicker by rememberSaveable(chatId) { mutableStateOf(false) }
    val currentOnNavigateToChat by rememberUpdatedState(onNavigateToChat)

    // A created fork opens in place of the menu that asked for it.
    LaunchedEffect(forkNavigation) {
        val forkId = forkNavigation ?: return@LaunchedEffect
        forkWithSummaryMessageId = null
        showsContinueInNewChatPicker = false
        viewModel.consumeForkNavigation(forkId)
        currentOnNavigateToChat(forkId)
    }

    val listState = rememberSaveable(chatId, saver = LazyListState.Saver) { LazyListState() }
    val follow = rememberAidenTranscriptFollowState(listState)

    val readAloudClient by coordinator.client.collectAsStateWithLifecycle()
    val sliderInstallations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val sliderActiveInstallationId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val activeInstallation = sliderInstallations.firstOrNull { it.id == sliderActiveInstallationId }
    val activeInstanceId = activeInstallation?.instanceId
    val canOfferLiveVoice = aidenCanOfferLiveVoice(
        installation = activeInstallation,
        server = serverInfo,
        isOnline = connectionState == AidenConnectionState.CONNECTED
    )
    val liveVoiceEntry = if (canOfferLiveVoice) onStartLiveVoice else null
    val liveVoiceInCatchUpMenu = liveVoiceEntry != null && catchUpRemaining != null
    val canWriteChat = activeInstallation?.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE) == true
    val sliderStore = coordinator.modelPreferenceStore
    val sliderTransport = remember(coordinator, chatId, viewModel) {
        val preferenceTransport = AidenAgentSliderPreferenceTransport(
            store = sliderStore,
            hostLoader = { requestedInstanceId ->
                val installation = coordinator.installationStore.activeInstallation
                val currentInstanceId = installation?.instanceId
                val client = coordinator.client.value
                val serverCapabilities = coordinator.serverInfo.value?.serverCapabilities
                if (client == null || installation == null || currentInstanceId == null ||
                    serverCapabilities?.contains(AidenRemoteCapability.CHAT_AGENT_SLIDER) != true ||
                    !installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_AGENT_SLIDER) ||
                    (requestedInstanceId != null && requestedInstanceId != currentInstanceId) ||
                    !coordinator.holdsReadAuthority(client, currentInstanceId)
                ) {
                    null
                } else {
                    // A network or decoding failure must surface as FAILED, not silently read as disconnected.
                    val catalog = client.modelCatalog()
                    if (coordinator.client.value !== client ||
                        coordinator.installationStore.activeInstallation?.instanceId != currentInstanceId
                    ) {
                        null
                    } else {
                        AidenAgentSliderHostSnapshot(
                            instanceId = currentInstanceId,
                            catalog = catalog,
                            unreadable = catalog.agentSlider == null &&
                                serverCapabilities.contains(AidenRemoteCapability.CHAT_AGENT_SLIDER),
                            permitted = true
                        )
                    }
                }
            },
            chatLoader = { requestedInstanceId, requestedChatId ->
                val installation = coordinator.installationStore.activeInstallation
                val currentChat = viewModel.chat.value
                if (installation == null || installation.instanceId != requestedInstanceId ||
                    currentChat == null || currentChat.id != requestedChatId ||
                    currentChat.isBotChat
                ) {
                    null
                } else {
                    val selection = AidenChatModelSelection(
                        providerId = viewModel.selectedProviderId.value,
                        modelId = viewModel.selectedModelId.value,
                        thinkingLevel = viewModel.selectedThinkingLevel.value
                    )
                    val isNewChat = currentChat.messages.isEmpty()
                    val stored = if (isNewChat) {
                        sliderStore.agentSliderPreference(requestedInstanceId)
                    } else {
                        sliderStore.chatAgentSliderPreference(requestedInstanceId, requestedChatId)
                    }
                    val chosenStopId = stored?.takeIf { it.selection == selection }?.stopId
                    AidenAgentSliderChatSnapshot(
                        instanceId = requestedInstanceId,
                        chatId = requestedChatId,
                        selection = selection,
                        chosenStopId = chosenStopId,
                        isBotChat = currentChat.isBotChat,
                        canWrite = !viewModel.isReadOnlyPresentation &&
                            coordinator.connectionState.value == AidenConnectionState.CONNECTED &&
                            installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE),
                        isNewChat = isNewChat
                    )
                }
            }
        )
        object : AidenAgentSliderTransport by preferenceTransport {
            override suspend fun updateChat(
                instanceId: String,
                chatId: String,
                selection: AidenChatModelSelection,
                chosenStopId: String?
            ): AidenAgentSliderChatSnapshot {
                // Persist first (on IO) so a failed write never leaves the view model ahead of
                // the slider's rolled-back snapshot. One store write carries the stop id.
                val settled = preferenceTransport.updateChat(instanceId, chatId, selection, chosenStopId)
                val providerId = selection.providerId
                val modelId = selection.modelId
                if (providerId != null && modelId != null) {
                    viewModel.selectModel(
                        providerId = providerId,
                        modelId = modelId,
                        thinkingLevel = selection.thinkingLevel,
                        exactLevel = true,
                        sliderStopId = chosenStopId,
                        persistPreference = false
                    )
                }
                return settled
            }
        }
    }
    val agentSliderController = remember(sliderTransport, activeInstanceId, chatId) {
        AidenAgentSliderController(
            scope = scope,
            transport = sliderTransport,
            initialInstanceId = activeInstanceId,
            initialChatId = chatId
        )
    }
    DisposableEffect(agentSliderController) {
        onDispose { agentSliderController.close() }
    }
    val agentSliderState by agentSliderController.state.collectAsStateWithLifecycle()
    val agentSliderOffered = chat?.let { currentChat ->
        AidenAgentSliderResolver.availableSlider(
            chat = currentChat,
            catalog = modelCatalog,
            serverCapabilities = serverInfo?.serverCapabilities,
            capabilities = activeInstallation?.deviceCapabilities.orEmpty()
        )
    } != null
    LaunchedEffect(agentSliderController, agentSliderOffered, readAloudClient, activeInstanceId, chat?.id) {
        if (!agentSliderOffered) {
            agentSliderController.updateHostSnapshot(null)
        } else if (readAloudClient != null && activeInstanceId != null) {
            agentSliderController.load()
        }
    }
    // A sent turn or an advanced chat revision means the Mac holds the pick now: clear the
    // local unsent marker so later model changes on the Mac or another device sync into the pill.
    LaunchedEffect(agentSliderController, agentSliderOffered, chat?.revision, isStartingSend) {
        if (agentSliderOffered && (isStartingSend || chat?.revision != null)) {
            agentSliderController.markChatSynced()
        }
    }
    LaunchedEffect(
        agentSliderController,
        agentSliderOffered,
        selectedProviderId,
        selectedModelId,
        selectedThinkingLevel,
        chat?.messages?.isEmpty(),
        agentSliderState.chat?.selection,
        agentSliderState.chat?.hasUnsentPick,
        agentSliderState.isSavingChat
    ) {
        if (!agentSliderOffered || agentSliderState.isSavingChat) return@LaunchedEffect
        val snapshot = agentSliderState.chat ?: return@LaunchedEffect
        if (snapshot.hasUnsentPick) return@LaunchedEffect
        val selection = AidenChatModelSelection(selectedProviderId, selectedModelId, selectedThinkingLevel)
        if (snapshot.selection == selection) return@LaunchedEffect
        val instance = activeInstanceId ?: return@LaunchedEffect
        val stored = if (chat?.messages?.isEmpty() == true) {
            sliderStore.agentSliderPreference(instance)
        } else {
            sliderStore.chatAgentSliderPreference(instance, chatId)
        }
        val chosenStopId = stored?.takeIf { it.selection == selection }?.stopId
        agentSliderController.updateChatSelection(selection, chosenStopId)
    }
    // Revision 47: a Workspace chat's total, or a Bot chat's month, re-read after each reply
    // settles and after a send the Mac refused.
    val spending = remember(chatId) { AidenSpendingNoticeState() }
    val spendingTransport = readAloudClient.takeIf { serverInfo?.supportsSpendingLimits == true }
    val spendingOwner = chat?.botId?.let { AidenSpendingOwner.Bot(it) } ?: AidenSpendingOwner.Chat(chatId)
    LaunchedEffect(spendingOwner, spendingTransport, isStreaming, chat?.messages?.size, sendRecoveryError) {
        spending.refresh(spendingOwner, spendingTransport)
    }
    // Revision 49: a Workspace chat's background jobs on the Mac. Not pushed: read after each
    // reply settles, and every few seconds while something runs or the list is open.
    val backgroundJobs = remember(chatId) { AidenBackgroundJobsState() }
    var showsBackgroundJobs by rememberSaveable(chatId) { mutableStateOf(false) }
    val backgroundJobsTransport = readAloudClient.takeIf { chat?.botId == null && serverInfo?.supportsBackgroundJobs == true }
    // Only while the chat is on screen: a backgrounded app never polls the Mac.
    val backgroundJobsLifecycle by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    val backgroundJobsVisible = backgroundJobsLifecycle.isAtLeast(Lifecycle.State.STARTED)
    LaunchedEffect(chatId, backgroundJobsTransport, isStreaming, chat?.messages?.size, showsBackgroundJobs, backgroundJobsVisible) {
        if (!backgroundJobsVisible) return@LaunchedEffect
        backgroundJobs.refresh(chatId, backgroundJobsTransport)
        while (backgroundJobsTransport != null && (backgroundJobs.runningCount > 0 || showsBackgroundJobs)) {
            delay(if (showsBackgroundJobs) 3_000 else 10_000)
            backgroundJobs.refresh(chatId, backgroundJobsTransport)
        }
    }
    // Revision 53: New worktree beside the composer until the chat's first message.
    val startsInNewWorktree by viewModel.startsInNewWorktree.collectAsStateWithLifecycle()
    val isSettingUpWorktree by viewModel.isSettingUpWorktree.collectAsStateWithLifecycle()
    val workspaceHasCommits by viewModel.workspaceHasCommits.collectAsStateWithLifecycle()
    val knownWorkspaces by coordinator.workspaces.collectAsStateWithLifecycle()
    val showsNewWorktreeChip = !viewModel.isReadOnlyPresentation && !isSettingUpWorktree &&
        AidenNewWorktreeAvailability.isOffered(
            chat = chat,
            workspace = knownWorkspaces.firstOrNull { it.id == chat?.workspaceId },
            server = serverInfo,
            hasCommits = workspaceHasCommits
        )
    LaunchedEffect(chatId, chat?.workspaceId, serverInfo?.supportsNewWorktrees, readAloudClient) {
        viewModel.refreshNewWorktreeRepository()
    }
    // The run-changes card trusts the workspace list's uncommitted count, which a run
    // that just settled may have made stale: a tree the list saw clean can hold edits
    // now. So the list is read again when a run in a folder workspace ends.
    var wasStreaming by remember(chatId) { mutableStateOf(false) }
    LaunchedEffect(isStreaming) {
        val settled = wasStreaming && !isStreaming
        wasStreaming = isStreaming
        if (settled && chat?.isBotChat != true &&
            knownWorkspaces.firstOrNull { it.id == chat?.workspaceId }?.hasFolder == true &&
            serverInfo?.capabilities?.contains(AidenRemoteCapability.GIT_READ) == true
        ) coordinator.refreshWorkspaces()
    }
    val readAloud = remember(readAloudClient, chatId) {
        AidenReadAloudPlayback(context.applicationContext, scope, readAloudClient, chatId) {
            readAloudClient != null && coordinator.client.value === readAloudClient
        }
    }
    val voiceInput = remember(context) { ComposerVoiceInputController(context.applicationContext) }
    val lifecycleOwner = LocalLifecycleOwner.current
    var pendingVoiceStart by remember { mutableStateOf(false) }
    var requestedNotificationPermission by rememberSaveable { mutableStateOf(false) }
    var progressSheet by rememberSaveable { mutableStateOf<String?>(null) }
    var selectTextFor by remember { mutableStateOf<String?>(null) }
    var visualViewerRequest by remember(chatId) { mutableStateOf<AidenVisualViewerRequest?>(null) }
    var visualSnapshotGallery by remember(chatId) { mutableStateOf<AidenMessageAttachment?>(null) }
    val currentVoiceMode by rememberUpdatedState(voiceInputMode)

    LaunchedEffect(isStreaming, chat?.messages?.lastOrNull()?.id) {
        if (isStreaming || (readAloud.activeMessageId != null && readAloud.activeMessageId != chat?.messages?.lastOrNull()?.id)) readAloud.stop()
    }
    DisposableEffect(readAloud, lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event -> if (event == Lifecycle.Event.ON_STOP) readAloud.stop() }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer); readAloud.stop() }
    }

    DisposableEffect(voiceInput, lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_STOP) voiceInput.cancelDiscardingRecording()
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            voiceInput.destroy()
        }
    }

    // Foreground means resumed and committed: a chat revealed under a predictive-back
    // gesture must not be marked read or have its notification quieted until the pop lands.
    val isCommittedDestination = LocalAidenIsCommittedDestination.current
    val committed by rememberUpdatedState(isCommittedDestination)
    DisposableEffect(lifecycleOwner, viewModel) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_START -> viewModel.startProgressObservation()
                Lifecycle.Event.ON_STOP -> viewModel.stopProgressObservation()
                Lifecycle.Event.ON_RESUME -> viewModel.setChatForegrounded(committed)
                Lifecycle.Event.ON_PAUSE -> {
                    viewModel.setChatForegrounded(false)
                    viewModel.flushDraft()
                }
                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        if (lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) {
            viewModel.startProgressObservation()
        }
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            viewModel.setChatForegrounded(false)
            viewModel.stopProgressObservation()
            viewModel.flushDraft()
        }
    }
    LaunchedEffect(viewModel, isCommittedDestination) {
        viewModel.setChatForegrounded(
            isCommittedDestination && lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)
        )
    }

    // Read once when the chat opens or the grant lands, and again on every
    // return to the foreground. Never polled.
    LaunchedEffect(simulators, serverInfo) { simulators.refreshChatDevices() }
    DisposableEffect(lifecycleOwner, simulators) {
        var skippedInitialResume = false
        val observer = LifecycleEventObserver { _, event ->
            if (event != Lifecycle.Event.ON_RESUME) return@LifecycleEventObserver
            // The first resume is the chat opening, already covered above.
            if (skippedInitialResume) simulators.refreshChatDevices() else skippedInitialResume = true
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(serverInfo) {
        viewModel.reconcileProgressAccess()
        if (progressSheet == "tasks" && !viewModel.canReadTaskProgress) progressSheet = null
        if (lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED) &&
            (viewModel.canReadTaskProgress || viewModel.canReadAgentRoster)
        ) {
            viewModel.startProgressObservation()
        }
    }

    AidenSimulatorViewer(simulators)

    fun dismissComposerKeyboard() {
        focusManager.clearFocus(force = true)
        keyboardController?.hide()
    }

    val composerDefaultModelRoute = modelCatalog?.defaults?.let { defaults ->
        val providerId = defaults["providerId"]
        val modelId = defaults["modelId"]
        if (providerId != null && modelId != null) AidenModelRoute(providerId, modelId) else null
    }
    val composerRecentModelRoutes = remember(selectedProviderId, selectedModelId, activeInstanceId) {
        activeInstanceId
            ?.let { coordinator.modelPreferenceStore.recentRoutes(it) }
            .orEmpty()
            .mapNotNull { recent ->
                val providerId = recent.providerId ?: return@mapNotNull null
                val modelId = recent.modelId ?: return@mapNotNull null
                AidenModelRoute(providerId, modelId)
            }
    }
    val showAgentSlider = agentSliderOffered && agentSliderState.showsSlider
    val agentSliderTriggerSlot: @Composable () -> Unit = {
        AidenAgentSliderTriggerPill(
            state = agentSliderState,
            onClick = {
                dismissComposerKeyboard()
                agentSliderController.setSheetPresented(true)
            }
        )
    }
    val composerPendingAttachments = remember(pendingAttachments, stagingAttachments) {
        pendingAttachments.map {
            AidenComposerPendingAttachment(
                id = it.id,
                name = it.name,
                isImage = it.kind == AidenAttachmentKind.IMAGE
            )
        } + stagingAttachments.map {
            AidenComposerPendingAttachment(id = it.id, name = it.name, isImage = it.isImage)
        }
    }

    val preparePickedUris: (List<Uri>) -> Unit = { selectedUris ->
        val remainingCapacity = (10 - pendingAttachments.size - stagingAttachments.size).coerceAtLeast(0)
        val uris = selectedUris.take(remainingCapacity)
        if (uris.isNotEmpty()) {
            val appContext = context.applicationContext
            val prepareUpload: suspend (AidenPickedUri) -> AidenAttachmentUpload? = { item ->
                val limit = if (item.isImage) {
                    AidenAttachmentPreparation.MAXIMUM_SOURCE_IMAGE_BYTES
                } else {
                    AidenAttachmentPreparation.MAXIMUM_TEXT_BYTES
                }
                val bytes = readContentUriBounded(appContext, item.uri, limit)
                when {
                    bytes == null -> null
                    item.isImage -> AidenAttachmentPreparation.imageUpload(
                        bytes,
                        item.name,
                        coroutineContext::ensureActive
                    )
                    else -> {
                        val mime = runCatching { appContext.contentResolver.getType(item.uri) }.getOrNull() ?: "text/plain"
                        AidenAttachmentPreparation.textUpload(bytes, item.name, mime)
                    }
                }
            }
            scope.launch {
                val picked = withContext(Dispatchers.IO) {
                    uris.map { uri ->
                        val displayName = getFileName(appContext, uri) ?: "Attachment"
                        val isImage = runCatching { appContext.contentResolver.getType(uri) }
                            .getOrNull()
                            ?.startsWith("image/") == true || isImageExtension(displayName)
                        AidenPickedUri(uri, displayName, isImage)
                    }
                }
                viewModel.prepareAndUpload(
                    items = picked,
                    describe = { AidenStagingAttachmentDraft(it.name, it.isImage) },
                    prepare = prepareUpload
                )
            }
        }
    }

    val prepareCapturedPhoto: (AidenCapturedPhoto) -> Unit = { photo ->
        val remainingCapacity = (10 - pendingAttachments.size - stagingAttachments.size).coerceAtLeast(0)
        if (remainingCapacity > 0) {
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                viewModel.prepareAndUpload(
                    items = listOf(photo),
                    describe = { AidenStagingAttachmentDraft(it.fileName, true) }
                ) { captured ->
                    AidenAttachmentPreparation.imageUpload(
                        captured.bytes,
                        captured.fileName,
                        coroutineContext::ensureActive
                    )
                }
            }
        }
    }

    fun startVoiceInput() {
        readAloud.stop()
        voiceInput.start(
            mode = currentVoiceMode,
            // Snapshot when voice actually starts, including after permission returns.
            // Keeping it in screen-level rememberUpdatedState would recompose the screen per edit.
            currentDraft = viewModel.draft.value,
            client = coordinator.client.value,
            updateDraft = viewModel::updateDraft
        )
    }

    val microphonePermissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission()
    ) { granted ->
        if (pendingVoiceStart) {
            pendingVoiceStart = false
            if (granted) startVoiceInput() else voiceInput.reportPermissionDenied()
        }
    }

    val notificationPermissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
        onResult = { }
    )

    LaunchedEffect(isStreaming) {
        if (
            isStreaming &&
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !requestedNotificationPermission &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestedNotificationPermission = true
            notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    LaunchedEffect(startVoiceOnOpen) {
        if (!startVoiceOnOpen || voiceInput.isListening || voiceInput.isBusy) return@LaunchedEffect
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
            startVoiceInput()
        } else {
            pendingVoiceStart = true
            microphonePermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    val imagePickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.PickMultipleVisualMedia(10),
        onResult = preparePickedUris
    )

    val filePickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenMultipleDocuments(),
        onResult = preparePickedUris
    )

    AidenTranscriptFollowEffects(
        state = follow,
        itemCount = AidenChatScroll.reverseLayoutItemCount(chat?.messages?.size ?: 0, showsLiveCard),
        leadingItemKey = if (showsLiveCard) LIVE_STREAM_ITEM_KEY else chat?.messages?.lastOrNull()?.id,
    )
    val streamingForJump by rememberUpdatedState(isStreaming)
    // Passed as a lambda so a latch flip recomposes only the rows that read it.
    // Only a streaming reply moves the edge, so idle rows keep their resize motion.
    val isPinnedToStreamingEdge = remember(follow) { { streamingForJump && follow.isFollowing } }
    val showsJumpToLatest by remember(follow) {
        derivedStateOf { follow.showsJumpToLatest(streamingForJump) }
    }

    val botIdentity = chat?.botId?.let { rememberAidenBotChatIdentity(coordinator, it, chat?.title.orEmpty()) }
    val canDeleteBot = botIdentity != null && aidenBotDeleteAvailable(serverInfo, botDeleter)
    var showBotFiles by remember(chatId) { mutableStateOf(false) }
    var confirmingBotDelete by remember(chatId) { mutableStateOf(false) }
    var isDeletingBot by remember(chatId) { mutableStateOf(false) }
    var showChatMenu by remember(chatId) { mutableStateOf(false) }
    var showRenameDialog by remember(chatId) { mutableStateOf(false) }
    var renamedTitle by remember(chatId) { mutableStateOf<String?>(null) }
    var renamedRevision by remember(chatId) { mutableStateOf<String?>(null) }
    val chatFallbackTitle = stringResource(R.string.chat_title_fallback)
    val chatDisplayTitle = renamedTitle ?: chat?.title?.takeIf { it.isNotEmpty() } ?: chatFallbackTitle
    val canRenameChat = canWriteChat && chat != null &&
        connectionState == AidenConnectionState.CONNECTED && !isStreaming && !isStartingSend &&
        !viewModel.isReadOnlyPresentation
    val renameErrorMessage = stringResource(R.string.chat_rename_error_default)
    val renameTransport = remember(coordinator, renameErrorMessage) {
        AidenChatRenameTransport { id, revision, title ->
            val client = coordinator.client.value ?: throw IllegalStateException(renameErrorMessage)
            val updated = client.renameChat(id, revision, title)
            if (updated.id != id) throw IllegalStateException(renameErrorMessage)
            updated
        }
    }
    LaunchedEffect(chat?.title, chat?.revision, renamedTitle, renamedRevision) {
        val title = renamedTitle
        val revision = renamedRevision
        if (title != null && revision != null && chat?.title == title && chat?.revision == revision) {
            renamedTitle = null
            renamedRevision = null
        }
    }

    if (showBotFiles) {
        AidenBotFilesSheet(chatId = chatId, coordinator = coordinator, onDismiss = { showBotFiles = false })
    }
    if (confirmingBotDelete && botIdentity != null) {
        AidenBotDeleteDialog(
            name = botIdentity.name,
            isDeleting = isDeletingBot,
            onDismiss = { confirmingBotDelete = false },
            onConfirm = {
                val cl = coordinator.client.value
                val deleter = botDeleter
                if (cl == null || deleter == null) {
                    confirmingBotDelete = false
                    return@AidenBotDeleteDialog
                }
                scope.launch {
                    isDeletingBot = true
                    try {
                        coordinator.deleteBot(cl,botIdentity.botId,deleter)
                        confirmingBotDelete = false
                        onNavigateBack()
                    } catch (e: kotlinx.coroutines.CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        confirmingBotDelete = false
                        coordinator.presentError(resources.getString(R.string.bot_delete_failed))
                    } finally {
                        isDeletingBot = false
                    }
                }
            }
        )
    }

    val renameTargetRevision = renamedRevision ?: chat?.revision
    if (showRenameDialog && chat != null && renameTargetRevision != null) {
        AidenChatRenameDialog(
            chatId = chatId,
            revision = renameTargetRevision,
            currentTitle = chatDisplayTitle,
            transport = renameTransport,
            onRenamed = { updated ->
                renamedTitle = updated.title
                renamedRevision = updated.revision
                viewModel.loadChat()
            },
            onDismissRequest = { showRenameDialog = false }
        )
    }

    workspaceFileReference?.let { reference ->
        val workspaceId = chat?.workspaceId
        if (workspaceId != null && chat?.isBotChat != true) {
            androidx.compose.ui.window.Dialog(onDismissRequest = { workspaceFileReference = null },
                properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false)) {
                sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceEnvironmentScreen(
                    workspaceId, coordinator, onNavigateBack = { workspaceFileReference = null }, initialReference = reference)
            }
        }
    }

    Scaffold(
        contentWindowInsets = WindowInsets.statusBars,
        topBar = {
            val botId = chat?.botId
            if (botId != null && botIdentity != null) {
                AidenBotChatTopBarWithCatchUp(
                    identity = botIdentity,
                    coordinator = coordinator,
                    isStreaming = isStreaming,
                    canStop = viewModel.canStopCurrentRun && !isStopping,
                    onStop = { viewModel.cancelTurn() },
                    onBack = onNavigateBack,
                    onOpenProfile = { onNavigateToBotProfile(botId) },
                    onOpenFiles = { showBotFiles = true },
                    canDelete = canDeleteBot,
                    onDelete = { confirmingBotDelete = true },
                    // A legacy Bot chat knows only its reply stream.
                    avatarState = rememberAidenBotAvatarState(botId, aidenBotStreamAvatarTarget(streamState, stopRequestedThisTurn)),
                    catchUpRemaining = catchUpRemaining,
                    onCatchUpNext = onCatchUpNext,
                    onCatchUpExit = onCatchUpExit,
                    holdsAttachments = holdsAttachments,
                    onStartLiveVoice = liveVoiceEntry,
                    liveVoiceMachineName = activeInstallation?.name
                )
            } else {
                TopAppBar(
                    title = {
                        Column {
                            Text(
                                text = chatDisplayTitle,
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.Bold,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                            // Workspace chats show the model the next turn will use; Bot
                            // chats keep their Bot-owned model.
                            val subtitleProviderId = if (chat?.isBotChat == true) chat?.providerId else selectedProviderId ?: chat?.providerId
                            val subtitleModelId = if (chat?.isBotChat == true) chat?.modelId else selectedModelId ?: chat?.modelId
                            subtitleModelId?.let { modelId ->
                                val providers = modelCatalog?.providers.orEmpty()
                                val provider = providers.firstOrNull { it.id == subtitleProviderId }
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    if (subtitleProviderId != null) {
                                        AidenProviderIcon(
                                            providerId = subtitleProviderId,
                                            providerLabel = provider?.label ?: subtitleProviderId,
                                            modelId = modelId,
                                            artwork = provider?.artwork,
                                            size = 14.dp,
                                            modifier = Modifier.clearAndSetSemantics {}
                                        )
                                        Spacer(Modifier.width(6.dp))
                                    }
                                    Text(
                                        text = aidenModelDisplayLabel(providers, subtitleProviderId, modelId),
                                        style = MaterialTheme.typography.labelMedium,
                                        color = palette.secondary,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis
                                    )
                                }
                            }
                        }
                    },
                    navigationIcon = {
                        if (LocalAidenShowsUpNavigation.current) IconButton(onClick = onNavigateBack) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.action_back), tint = palette.foreground)
                        }
                    },
                    actions = {
                        if (liveVoiceEntry != null && catchUpRemaining == null) {
                            AidenLiveVoiceEntryPill(
                                onClick = liveVoiceEntry,
                                machineName = activeInstallation?.name
                            )
                        }
                        if (isStreaming) {
                            IconButton(
                                onClick = { viewModel.cancelTurn() },
                                enabled = viewModel.canStopCurrentRun && !isStopping
                            ) {
                                Icon(Icons.Default.Stop, contentDescription = stringResource(R.string.action_stop), tint = palette.danger)
                            }
                        }
                        if (onCatchUpExit != null && catchUpRemaining != null) {
                            AidenCatchUpExitToolbarButton(
                                holdsAttachments = holdsAttachments,
                                onExit = onCatchUpExit
                            )
                        }
                        AidenCatchUpNextToolbarButton(
                            remainingCount = catchUpRemaining,
                            holdsAttachments = holdsAttachments,
                            onNext = onCatchUpNext
                        )
                        val latestForkableMessageId = remember(chat?.messages) {
                            val msgs = chat?.messages.orEmpty()
                            msgs.lastOrNull { AidenChatForkEligibility.canForkFrom(msgs, it.id) }?.id
                        }
                        val canForkFromSessionMenu = viewModel.canFork && !isForking && latestForkableMessageId != null
                        val readAloudCandidateId = remember(chat?.messages, isStreaming, serverInfo) {
                            if (isStreaming || serverInfo?.features?.contains("tts-v1") != true) null
                            else chat?.messages?.lastOrNull()?.takeIf { it.isReadAloudEligible }?.id
                        }
                        val activeReadAloudId = readAloud.activeMessageId
                        val canToggleReadAloudFromMenu = activeReadAloudId != null || readAloudCandidateId != null
                        val hasSessionMenuItems = (canWriteChat && chat != null) ||
                            canForkFromSessionMenu ||
                            canToggleReadAloudFromMenu ||
                            onOpenWorkspaceFiles != null ||
                            liveVoiceInCatchUpMenu
                        if (hasSessionMenuItems) {
                            Box {
                                IconButton(onClick = { showChatMenu = true }) {
                                    Icon(
                                        imageVector = Icons.Default.MoreVert,
                                        contentDescription = stringResource(R.string.action_more_options),
                                        tint = palette.foreground
                                    )
                                }
                                DropdownMenu(
                                    expanded = showChatMenu,
                                    onDismissRequest = { showChatMenu = false },
                                    shape = MaterialTheme.shapes.large,
                                    containerColor = MaterialTheme.colorScheme.surfaceContainer
                                ) {
                                    if (canWriteChat && chat != null) {
                                        DropdownMenuItem(
                                            text = { Text(stringResource(R.string.action_rename)) },
                                            leadingIcon = {
                                                Icon(Icons.Default.Edit, contentDescription = null)
                                            },
                                            onClick = {
                                                showChatMenu = false
                                                showRenameDialog = true
                                            },
                                            enabled = canRenameChat
                                        )
                                    }
                                    if (canForkFromSessionMenu) {
                                        DropdownMenuItem(
                                            text = { Text(stringResource(R.string.chat_menu_fork)) },
                                            leadingIcon = {
                                                Icon(Icons.AutoMirrored.Filled.CallSplit, contentDescription = null)
                                            },
                                            onClick = {
                                                showChatMenu = false
                                                viewModel.fork(latestForkableMessageId, AidenChatForkPosition.AFTER)
                                            }
                                        )
                                    }
                                    if (canToggleReadAloudFromMenu) {
                                        val isReading = activeReadAloudId != null
                                        DropdownMenuItem(
                                            text = {
                                                Text(
                                                    stringResource(
                                                        if (isReading) R.string.chat_menu_stop_reading
                                                        else R.string.chat_menu_read_aloud
                                                    )
                                                )
                                            },
                                            leadingIcon = {
                                                Icon(
                                                    if (isReading) Icons.Default.Stop else Icons.AutoMirrored.Filled.VolumeUp,
                                                    contentDescription = null
                                                )
                                            },
                                            onClick = {
                                                showChatMenu = false
                                                if (isReading) {
                                                    readAloud.stop()
                                                } else if (readAloudCandidateId != null) {
                                                    voiceInput.cancelDiscardingRecording()
                                                    readAloud.toggle(readAloudCandidateId)
                                                }
                                            }
                                        )
                                    }
                                    if (onOpenWorkspaceFiles != null) {
                                        DropdownMenuItem(
                                            text = { Text(stringResource(R.string.workspace_action_files)) },
                                            leadingIcon = {
                                                Icon(Icons.Default.Folder, contentDescription = null)
                                            },
                                            onClick = {
                                                showChatMenu = false
                                                onOpenWorkspaceFiles()
                                            }
                                        )
                                    }
                                    if (liveVoiceInCatchUpMenu) {
                                        DropdownMenuItem(
                                            text = { Text(stringResource(R.string.live_voice_start_call)) },
                                            leadingIcon = {
                                                Icon(Icons.Outlined.GraphicEq, contentDescription = null)
                                            },
                                            onClick = {
                                                showChatMenu = false
                                                liveVoiceEntry()
                                            }
                                        )
                                    }
                                }
                            }
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = palette.canvas,
                        titleContentColor = palette.foreground
                    )
                )
            }
        },
        bottomBar = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .windowInsetsPadding(WindowInsets.navigationBars)
                    // MainActivity is edge-to-edge, so adjustResize only delivers IME
                    // insets (Android 8-10 need it to report them at all) and never
                    // resizes the window: this is the one IME owner. The padding follows
                    // the live insets, so a return from another app with the keyboard
                    // restored lifts the composer again. Insets consumption contributes
                    // only the IME delta beyond the navigation bar.
                    .imePadding()
                    .aidenReadableWidth()
                    .zIndex(1f)
            ) {
                // Pending Approval Banner
                AnimatedVisibility(
                    visible = pendingApproval != null,
                    enter = aidenBannerEnter(reduceMotion),
                    exit = aidenBannerExit(reduceMotion)
                ) {
                    pendingApproval?.let { approval ->
                        Card(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp, vertical = 6.dp)
                                .shadow(elevation = 8.dp, shape = MaterialTheme.shapes.extraLarge),
                            colors = CardDefaults.cardColors(containerColor = palette.raised),
                            shape = MaterialTheme.shapes.extraLarge
                        ) {
                            AidenApprovalCardContent(
                                approval = approval,
                                enabled = connectionState == AidenConnectionState.CONNECTED && !isRespondingToApproval && !isStopping,
                                onRespond = { decision, scope -> viewModel.respondToApproval(decision, approval.id, scope) },
                                modifier = Modifier.padding(16.dp)
                            )
                        }
                    }
                }

                // Revision 61: a typed card's answered line, in the card's place while the run goes on.
                val answeredLine = answeredApproval?.takeIf { pendingApproval == null && streamState?.isTerminal != true }
                AnimatedVisibility(
                    visible = answeredLine != null,
                    enter = aidenBannerEnter(reduceMotion),
                    exit = aidenBannerExit(reduceMotion)
                ) {
                    answeredLine?.let { line ->
                        AidenApprovalAnsweredRow(
                            title = line.title,
                            answered = line.answered,
                            modifier = Modifier.padding(horizontal = 24.dp, vertical = 6.dp)
                        )
                    }
                }

                // Pending Question Banner
                AnimatedVisibility(
                    visible = pendingQuestion != null,
                    enter = aidenBannerEnter(reduceMotion),
                    exit = aidenBannerExit(reduceMotion)
                ) {
                    pendingQuestion?.let { question ->
                        key(question.id) {
                            AidenQuestionCard(
                                prompt = question,
                                enabled = connectionState == AidenConnectionState.CONNECTED &&
                                    !isRespondingToQuestion && !isStopping,
                                onSubmit = { request ->
                                    viewModel.respondToQuestion(request, question.id)
                                }
                            )
                        }
                    }
                }

                spending.spending?.let { current ->
                    AidenSpendingNotice(
                        spending = current,
                        botName = null,
                        isAllowing = spending.isAllowing,
                        canAllow = coordinator.installationStore.activeInstallation?.hasNegotiatedAccess(
                            if (chat?.botId != null) AidenRemoteCapability.BOT_WRITE else AidenRemoteCapability.CHAT_WRITE
                        ) == true,
                        errorMessage = spending.errorMessage,
                        onAllowMore = { scope.launch { spending.allowMore(spendingTransport) } },
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp)
                    )
                }
                if ((pendingSend != null || sendRecoveryError != null) && !isStartingSend && !isRetryingInput) {
                    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)) {
                        Text(aidenSendRecoveryMessage(sendRecoveryError, pendingSend, isWaitingToRetryRateLimitedSend, isPendingSendRefusedBecauseBusy),
                            style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                        Row {
                            TextButton(onClick = { viewModel.send(retry = true) }, enabled = viewModel.canRetrySend) { Text("Retry message") }
                            TextButton(onClick = { viewModel.discardPendingSend() }) { Text("I checked — dismiss") }
                        }
                    }
                }
                // Error Banner
                AnimatedVisibility(
                    visible = presentedError != null || readAloud.error != null,
                    enter = aidenBannerEnter(reduceMotion),
                    exit = aidenBannerExit(reduceMotion)
                ) {
                    (presentedError ?: readAloud.error)?.let { err ->
                        AidenChatErrorBanner(
                            message = err,
                            onContinueInNewChat = if (continueInNewChatOffer != null && presentedError != null) {
                                {
                                    coordinator.refreshWorkspaces()
                                    showsContinueInNewChatPicker = true
                                }
                            } else null,
                            continueEnabled = !isForking
                        )
                    }
                }

                // Keeps the last live values while collapsing so the pill never empties mid-exit.
                AidenComposerReveal(
                    value = readAloud.activeMessageId?.let {
                        AidenReadAloudMiniPlayerState(
                            phase = readAloud.phase,
                            label = readAloud.progressLabel,
                            progressRatio = readAloud.progressRatio,
                            totalSegments = readAloud.totalSegments
                        )
                    }
                ) { state ->
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp, vertical = 4.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        AidenReadAloudMiniPlayer(
                            phase = state.phase,
                            label = state.label,
                            progressRatio = state.progressRatio,
                            totalSegments = state.totalSegments,
                            onStop = { readAloud.stop() }
                        )
                    }
                }

                if (viewModel.isHeldByForkSummary && (draft.isNotBlank() || pendingAttachments.isNotEmpty())) {
                    Text(
                        text = AidenChatForkErrors.SUMMARY_HOLD_MESSAGE,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 20.dp, vertical = 4.dp)
                    )
                }

                if (backgroundJobs.runningCount > 0) {
                    AidenBackgroundJobsChip(
                        running = backgroundJobs.runningCount,
                        onClick = { showsBackgroundJobs = true },
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp)
                    )
                }
                if (canReadTaskProgress || canReadAgentRoster) {
                    AidenChatProgressControls(
                        taskProgress = taskProgress.takeIf { canReadTaskProgress },
                        currentRoster = currentAgentRoster.takeIf { canReadAgentRoster },
                        rosterHistory = if (canReadAgentRoster) agentRosterHistory else emptyList(),
                        connectionState = progressConnectionState,
                        onTasksClick = { progressSheet = "tasks" },
                        onAgentsClick = { progressSheet = "agents" },
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp, vertical = 4.dp),
                        isRunning = isStreaming
                    )
                }

                if (isSettingUpWorktree) {
                    AidenNewWorktreeSetupRow(
                        onCancel = { viewModel.cancelWorktreeSetup() },
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp)
                    )
                }
                if (showsNewWorktreeChip) {
                    AidenNewWorktreeChip(
                        isOn = startsInNewWorktree,
                        onToggle = { viewModel.setStartsInNewWorktree(it) },
                        enabled = !isStartingSend,
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp)
                    )
                }
                if (simulatorDevices.isNotEmpty()) {
                    AidenSimulatorDeviceButton(
                        count = simulatorDevices.size,
                        onClick = {
                            dismissComposerKeyboard()
                            simulators.openViewer()
                        },
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp)
                    )
                }
                val macOnlyAgentNotice = chat?.let { currentChat ->
                    val replyModel = modelCatalog?.providers
                        ?.firstOrNull { it.id == selectedProviderId }
                        ?.models?.firstOrNull { it.id == selectedModelId }
                    AidenChatModelAuthority.macOnlyAgentNotice(currentChat, modelCatalog, replyModel?.label)
                }
                if (macOnlyAgentNotice != null) {
                    Text(
                        text = macOnlyAgentNotice,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 20.dp, vertical = 4.dp)
                    )
                }

                // A pending question occupies the composer without discarding its draft.
                if (pendingQuestion == null) {
                    AidenComposerView(
                    draft = draft,
                    onDraftChange = { viewModel.updateDraft(it) },
                    modelSlot = if (showAgentSlider) agentSliderTriggerSlot else null,
                    onSend = {
                        voiceInput.stopBeforeSubmittingDraft()
                        // Sending is an explicit request to watch the reply.
                        follow.jumpToLatest()
                        viewModel.send()
                    },
                    onStop = { viewModel.cancelTurn() },
                    canStop = viewModel.canStopCurrentRun && !isStopping,
                    canSend = viewModel.canSend && !hasActiveStream &&
                        preparingAttachmentBatches == 0 && !isUploadingAttachment,
                    isStreaming = isStreaming,
                    showsRunInputOptions = viewModel.showsRunInputOptions,
                    canSubmitRunInput = viewModel.canSubmitRunInput,
                    onSubmitRunInput = { mode -> viewModel.submitRunInput(mode) },
                    runInputMode = runInputMode,
                    onRunInputModeChange = { mode -> viewModel.setRunInputMode(mode) },
                    runInputReceipt = runInputReceipt,
                    selectedSkill = selectedSkill,
                    onClearSkill = { viewModel.clearSelectedSkill() },
                    composerSuggestions = composerSuggestions,
                    onSelectSuggestion = { suggestion ->
                        when (suggestion) {
                            is AidenComposerSuggestion.Skill -> viewModel.selectSkillSuggestion(suggestion.entry)
                            else -> viewModel.selectMentionSuggestion(suggestion)
                        }
                    },
                    isVoiceListening = voiceInput.isListening,
                    isVoiceBusy = voiceInput.isBusy,
                    voiceController = voiceInput,
                    onCancelVoice = { voiceInput.cancelDiscardingRecording() },
                    onAddPhotoUris = preparePickedUris,
                    onCameraPhotoCaptured = prepareCapturedPhoto,
                    onToggleVoice = {
                        dismissComposerKeyboard()
                        if (voiceInput.isListening) {
                            voiceInput.stopKeepingTranscript()
                        } else if (!voiceInput.isBusy) {
                            if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
                                startVoiceInput()
                            } else {
                                pendingVoiceStart = true
                                microphonePermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
                            }
                        }
                    },
                    pendingAttachments = composerPendingAttachments,
                    onRemoveAttachment = { att -> viewModel.removePendingAttachment(att.id) },
                    uploadProgress = uploadProgress,
                    onCancelUpload = { viewModel.cancelUploads() },
                    attachmentProgressById = attachmentUploadStates,
                    onRetryAttachment = { attachment -> viewModel.retryAttachmentUpload(attachment.id) },
                    attachmentThumbnailLoader = { attachment ->
                        val reference = pendingAttachments.firstOrNull { it.id == attachment.id }
                        if (reference == null || reference.kind != AidenAttachmentKind.IMAGE) {
                            null
                        } else {
                            viewModel.attachmentImageData(
                                AidenMessageAttachment(
                                    id = reference.id,
                                    name = reference.name,
                                    mimeType = reference.mimeType,
                                    kind = reference.kind,
                                    size = reference.size
                                )
                            )
                        }
                    },
                    onAddImage = {
                        dismissComposerKeyboard()
                        imagePickerLauncher.launch(
                            PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)
                        )
                    },
                    onAddFile = {
                        dismissComposerKeyboard()
                        filePickerLauncher.launch(
                            arrayOf(
                                "image/*",
                                "text/*",
                                "application/json",
                                "application/xml",
                                "application/yaml",
                                "application/javascript"
                            )
                        )
                    },
                    // Bot chats keep their Bot-owned model; only Workspace
                    // chats expose the composer picker.
                    selectedProvider = if (chat?.isBotChat == true) null
                        else modelCatalog?.providers?.firstOrNull { it.id == selectedProviderId },
                    selectedModel = if (chat?.isBotChat == true) null
                        else modelCatalog?.providers?.firstOrNull { it.id == selectedProviderId }
                            ?.models?.firstOrNull { it.id == selectedModelId },
                    selectedThinkingLevel = if (chat?.isBotChat == true) null else selectedThinkingLevel,
                    availableProviders = if (showAgentSlider || chat == null || chat?.isBotChat == true) emptyList()
                        else modelCatalog?.visibleProviders.orEmpty(),
                    onSelectModel = if (showAgentSlider || chat == null || chat?.isBotChat == true) null else { provider, model, level ->
                        viewModel.selectModel(provider.id, model.id, level)
                    },
                    defaultModelRoute = composerDefaultModelRoute,
                    // Recents change only on an explicit pick, which also moves the selection.
                    recentModelRoutes = composerRecentModelRoutes,
                    placeholder = if (chat?.isBotChat == true) aidenBotChatPlaceholder(botIdentity?.name) else stringResource(R.string.chat_composer_placeholder),
                    isReadOnly = false,
                    voiceErrorMessage = voiceInput.errorMessage,
                    modifier = Modifier.fillMaxWidth()
                )
                }
            }
        },
        containerColor = palette.canvas
    ) { padding ->
        val rawMessages = chat?.messages ?: emptyList()
        val isBotChat = chat?.isBotChat == true

        // Stable row inputs keep settled transcript rows skippable while the
        // streaming card recomposes on every token.
        val reversedMessages = remember(rawMessages) { rawMessages.asReversed() }
        val loadAttachmentImage = remember(viewModel) { viewModel::attachmentImageData }
        val onCopyMessage = remember(context) { { text: String -> copyToClipboard(context, text) } }
        val onShareMessage = remember(context) { { text: String -> shareText(context, text) } }
        val onAskAboutMessage: ((String) -> Unit)? = if (viewModel.isReadOnlyPresentation) null else
            remember(viewModel) { { text: String -> viewModel.askAbout(text); Unit } }
        val onSelectMessageText = remember { { text: String -> selectTextFor = text } }
        // Revision 35: a tapped snapshot opens the interactive viewer when the Mac serves it.
        // A WebView too old for the viewer's main-frame channel keeps snapshots and text.
        val canOpenInteractiveVisuals = remember(serverInfo, viewModel) {
            viewModel.canOpenInteractiveVisuals && aidenVisualViewerSupported()
        }
        val openVisualViewer = remember { { request: AidenVisualViewerRequest -> visualViewerRequest = request } }
        val onOpenVisual: ((AidenVisualViewerRequest) -> Unit)? =
            if (canOpenInteractiveVisuals) openVisualViewer else null
        // The same viewer page draws visuals live in their rows, a few at a time.
        val liveVisualSlots = remember(chatId, viewModel) {
            AidenLiveVisualSlots(hostKey = { viewModel.liveVisualHostKey })
        }
        // On metered data or with Data Saver on, rows keep their snapshot and Open interactive.
        val savesData = rememberAidenSavesData()
        val inlineVisualHost = remember(chatId, viewModel, canOpenInteractiveVisuals, viewModel.isReadOnlyPresentation, savesData) {
            if (!canOpenInteractiveVisuals || savesData) null else AidenInlineVisualHost(
                chatId = chatId,
                hostIdentity = viewModel.visualDocumentHostIdentity,
                cache = viewModel.visualDocumentCache,
                fetch = viewModel::visualDocument,
                slots = liveVisualSlots,
                onAddToMessage = if (viewModel.isReadOnlyPresentation) null else ({ text: String ->
                    viewModel.addVisualPrompt(text)
                    Unit
                })
            )
        }
        val canForkMessages = viewModel.canFork && !isForking
        // Under the latest reply between runs: what that run edited, with Review, and
        // Commit with `git:write`, in a workspace chat with a folder on a Mac sharing Git.
        // Once the Mac reports a clean tree (after a commit, here or on the Mac) it goes.
        val runChangesWorkspaceId = chat?.workspaceId?.takeIf { id ->
            onNavigateToGit != null && !isStreaming && !isBotChat &&
                AidenRunChanges.mayHoldEdits(knownWorkspaces.firstOrNull { it.id == id }) &&
                serverInfo?.capabilities?.contains(AidenRemoteCapability.GIT_READ) == true
        }
        val latestRunChanges = remember(rawMessages, runChangesWorkspaceId) {
            if (runChangesWorkspaceId == null) null else AidenRunChanges.latest(rawMessages)
        }
        val canCommitRunChanges = !viewModel.isReadOnlyPresentation &&
            serverInfo?.capabilities?.contains(AidenRemoteCapability.GIT_WRITE) == true
        val canForkMessagesWithSummary = canForkMessages && viewModel.canForkWithSummary
        val forkLineage = chat?.forkedFrom
        val forkSummary = forkLineage?.summary
        val forkSummaryAnchored = forkSummary != null &&
            rawMessages.any { it.id == forkSummary.afterMessageId }
        val onOpenMessageUrl = remember(uriHandler, isBotChat) {
            { url: String ->
                if (!isBotChat && AidenWorkspaceFileLink.path(url) != null) workspaceFileReference = url
                else if (url.toUri().scheme?.lowercase() in listOf("https", "http", "mailto")) {
                    try { uriHandler.openUri(url) } catch (_: Exception) {}
                }
            }
        }
        val onOpenProducedFile: ((AidenProducedFile) -> Unit)? = remember(isBotChat, chat?.workspaceId) {
            if (isBotChat || chat?.workspaceId == null) null
            else ({ file: AidenProducedFile ->
                aidenProducedFileWorkspaceReference(file)?.let { workspaceFileReference = it }
            })
        }
        val footerReveal = remember(chatId) { AidenMessageFooterReveal(clock = SystemClock::uptimeMillis) }
        val workspaceHtmlLoader: suspend (String) -> AidenWorkspaceFileDocument? = remember(coordinator, chat?.workspaceId) {
            val workspaceId = chat?.workspaceId
            { reference ->
                val client = coordinator.client.value
                val instanceId = coordinator.activeInstanceId
                val cached = if (workspaceId != null && instanceId != null) {
                    withContext(Dispatchers.IO) {
                        coordinator.workspaceCache.document(reference, instanceId, workspaceId)
                    }
                } else null
                if (workspaceId == null || client == null || instanceId == null) {
                    cached
                } else {
                    try {
                        val document = client.workspaceLinkedFile(workspaceId, reference)
                        withContext(Dispatchers.IO) {
                            if (coordinator.holdsReadAuthority(client, instanceId)) {
                                coordinator.workspaceCache.store(document, instanceId, workspaceId)
                            }
                        }
                        document
                    } catch (error: kotlinx.coroutines.CancellationException) {
                        throw error
                    } catch (_: Exception) {
                        cached
                    }
                }
            }
        }
        val forkSummaryCard: @Composable () -> Unit = {
            forkSummary?.let { summary ->
                AidenForkSummaryCard(
                    summary = summary,
                    palette = palette,
                    busy = isUpdatingForkSummary,
                    canManage = viewModel.canManageForkSummary,
                    onCancel = viewModel::cancelForkSummary,
                    onRetry = viewModel::retryForkSummary,
                    onSkip = viewModel::skipForkSummary,
                    body = { text ->
                        AidenMarkdownView(
                            content = text,
                            palette = palette,
                            onOpenUrl = onOpenMessageUrl,
                            onCopy = onCopyMessage,
                            selectable = true
                        )
                    }
                )
            }
        }

        // Revision 46: a browser recording's Play reads the video from a Mac that serves it.
        val canPlayBrowserRecordings = remember(serverInfo, viewModel) { viewModel.canPlayBrowserRecordings }
        val recordingPlayback = remember(viewModel, canPlayBrowserRecordings) {
            if (canPlayBrowserRecordings) {
                AidenBrowserRecordingPlayback(load = viewModel::browserRecording, release = viewModel::releaseBrowserRecording)
            } else {
                null
            }
        }

        Box(
            modifier = Modifier
                .fillMaxSize()
                .aidenReadableWidth()
                // Keep the transcript beneath the floating composer. The list's
                // own bottom inset still makes the latest message fully reachable.
                .padding(top = padding.calculateTopPadding())
        ) {
            CompositionLocalProvider(
                LocalAidenBrowserRecordingPlayback provides recordingPlayback,
                LocalAidenInlineVisualHost provides inlineVisualHost
            ) {
                LazyColumn(
                    reverseLayout = true,
                    state = listState,
                    modifier = Modifier
                        .fillMaxSize()
                        .aidenMessageTapToReveal(
                            key = chatId,
                            onTap = { footerReveal.tapTranscript() },
                            pass = PointerEventPass.Final
                        )
                        .aidenTranscriptFollow(follow)
                        .padding(horizontal = 16.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    contentPadding = PaddingValues(
                        top = 16.dp,
                        bottom = padding.calculateBottomPadding() + 16.dp
                    )
                ) {
                    // Only a chat with nothing saved previews its transcript; a saved one renders
                    // at once and refreshes underneath.
                    if (chat == null && isLoadingTranscript) {
                        item(key = "transcript_skeleton") { AidenTranscriptSkeleton() }
                    }

                    // When streaming, active generation is the latest item (index 0 in reverse layout)
                    if (showsLiveCard) {
                        item(key = LIVE_STREAM_ITEM_KEY) {
                            // Per-token state is read inside the item so each
                            // update recomposes only this card, not the screen.
                            val liveText by liveTextState
                            val reasoning by liveReasoningState
                            val tools by liveToolsState
                            val activityTimeline by viewModel.activityTimeline.collectAsStateWithLifecycle()
                            val isWaitingForNetwork by viewModel.isWaitingForNetwork.collectAsStateWithLifecycle()
                            val livePendingApproval by viewModel.pendingApproval.collectAsStateWithLifecycle()
                            ActiveStreamingCard(
                                liveText = liveText,
                                reasoning = reasoning,
                                tools = tools,
                                activityTimeline = activityTimeline,
                                isBotChat = isBotChat,
                                palette = palette,
                                onCopyMessage = onCopyMessage,
                                onOpenMessageUrl = onOpenMessageUrl,
                                onOpenProducedFile = onOpenProducedFile,
                                liveStart = AidenTurnElapsed.liveStart(activityTimeline, rawMessages),
                                isWaitingForNetwork = isWaitingForNetwork,
                                pendingApprovalToolName = livePendingApproval?.toolName,
                                isActive = isStreaming
                            )
                            AidenStreamingFollowTrigger(follow, liveText.length + reasoning.length)
                        }
                    }

                    itemsIndexed(
                        items = reversedMessages,
                        key = { _, msg -> msg.id }
                    ) { index, message ->
                        val pos = calculateClusterPosition(index, reversedMessages)
                        val isLastInCluster = pos == MessageClusterPosition.LAST || pos == MessageClusterPosition.SINGLE
                        val forkActions = remember(message.id, rawMessages, canForkMessages, canForkMessagesWithSummary) {
                            if (!canForkMessages) return@remember null
                            val actions = AidenMessageForkActions(
                                onForkFromHere = if (AidenChatForkEligibility.canForkFrom(rawMessages, message.id)) {
                                    { viewModel.fork(message.id, AidenChatForkPosition.AFTER) }
                                } else null,
                                onForkWithSummary = if (canForkMessagesWithSummary &&
                                    AidenChatForkEligibility.canForkWithSummary(rawMessages, message.id)
                                ) {
                                    { forkWithSummaryMessageId = message.id }
                                } else null,
                                onEditInFork = if (AidenChatForkEligibility.canEditInFork(rawMessages, message.id)) {
                                    { viewModel.fork(message.id, AidenChatForkPosition.BEFORE) }
                                } else null
                            )
                            actions.takeUnless { it.isEmpty }
                        }

                        val onTapMessage = remember(footerReveal, message.id) {
                            { footerReveal.tapMessage(message.id) }
                        }
                        val onTouchFooter = remember(footerReveal) {
                            { footerReveal.touchFooter() }
                        }
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (message.role == AidenChatRole.USER) {
                            UserMessageRow(
                                message = message,
                                position = pos,
                                footerRevealed = footerReveal.shows(message.id),
                                onTapMessage = onTapMessage,
                                onTouchFooter = onTouchFooter,
                                palette = palette,
                                loadAttachmentImage = loadAttachmentImage,
                                onCopy = onCopyMessage,
                                onOpenUrl = onOpenMessageUrl,
                                onShare = onShareMessage,
                                onSelectText = onSelectMessageText,
                                onAskAbout = onAskAboutMessage,
                                forkActions = forkActions
                            )
                        } else {
                            val readAloudEligible = !isStreaming &&
                                serverInfo?.features?.contains("tts-v1") == true &&
                                chat?.messages?.lastOrNull()?.id == message.id &&
                                message.isReadAloudEligible
                            val readAloudActive = readAloud.activeMessageId == message.id
                            // Remembered per message so settled rows stay skippable.
                            val onReadAloudMessage = remember(readAloud, voiceInput, message.id) {
                                { voiceInput.cancelDiscardingRecording(); readAloud.toggle(message.id) }
                            }
                            AssistantMessageRow(
                                message = message,
                                footerRevealed = footerReveal.shows(message.id, readingAloud = readAloudActive),
                                onTapMessage = onTapMessage,
                                onTouchFooter = onTouchFooter,
                                isBotChat = isBotChat,
                                palette = palette,
                                loadAttachmentImage = loadAttachmentImage,
                                onCopy = onCopyMessage,
                                onShare = onShareMessage,
                                onSelectText = onSelectMessageText,
                                onAskAbout = onAskAboutMessage,
                                onReadAloud = if (readAloudEligible) onReadAloudMessage else null,
                                readAloudActive = readAloudActive,
                                appControlsAvailable = viewModel.canReadAppControls,
                                appControlsCanRespond = viewModel.canRespondAppControls,
                                appControlsCache = viewModel.appControlsCache,
                                loadAppControls = viewModel::loadAppControls,
                                applyAppControl = viewModel::applyAppControl,
                                appProposalsCache = viewModel.appProposalsCache,
                                loadAppProposal = viewModel::loadAppProposal,
                                respondAppProposal = viewModel::respondAppProposal,
                                onOpenUrl = onOpenMessageUrl,
                                onOpenProducedFile = onOpenProducedFile,
                                forkActions = forkActions,
                                isPinnedToStreamingEdge = isPinnedToStreamingEdge,
                                imageArrivalRevealGenerationId = message.timeline?.generationId
                                    ?.takeIf { it in imageArrivalRevealIds },
                                onImageArrivalRevealed = viewModel::finishImageArrivalReveal,
                                onOpenVisual = onOpenVisual,
                                loadWorkspaceHtml = workspaceHtmlLoader,
                                runChanges = latestRunChanges?.takeIf { it.messageId == message.id }?.changes,
                                onReviewChanges = {
                                    runChangesWorkspaceId?.let { onNavigateToGit?.invoke(it, false) }
                                },
                                onCommitChanges = if (canCommitRunChanges) ({
                                    runChangesWorkspaceId?.let { onNavigateToGit?.invoke(it, true) }
                                }) else null
                            )
                        }
                        // The summary stands where the copied conversation ends.
                        if (forkSummaryAnchored && forkSummary.afterMessageId == message.id) {
                            forkSummaryCard()
                        }
                        }
                    }

                    // The top of the reversed transcript: where this fork came from.
                    if (forkLineage != null) {
                        item(key = "fork_lineage") {
                            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                AidenForkLineageRow(
                                    source = forkSource ?: AidenChatForkSource.Resolving(forkLineage.chatId),
                                    palette = palette,
                                    onOpenSource = onNavigateToChat
                                )
                                if (!forkSummaryAnchored) forkSummaryCard()
                            }
                        }
                    }

                    // Last in reverse layout, so it sits above the oldest message.
                    // Earlier pages join the end of the list, leaving the anchored
                    // rows and the reader's position where they were.
                    if (hasOlderMessages) {
                        item(key = "load_earlier_messages") {
                            AidenLoadEarlierMessages(
                                isLoading = isLoadingEarlierMessages,
                                onClick = {
                                    follow.detach()
                                    viewModel.loadEarlierMessages()
                                }
                            )
                        }
                    }
                }
            }

            // Content fades into the canvas beneath the top app bar and behind the
            // floating composer instead of ending on a hard edge.
            Spacer(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .height(16.dp)
                    .exponentialVerticalScrim(palette.canvas, startYPercentage = 1f, endYPercentage = 0f)
            )
            Column(modifier = Modifier.align(Alignment.BottomCenter).fillMaxWidth()) {
                Spacer(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(24.dp)
                        .exponentialVerticalScrim(palette.canvas)
                )
                Spacer(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(padding.calculateBottomPadding())
                        .background(palette.canvas)
                )
            }

            // Jump to Bottom Floating Capsule Button
            AidenJumpToBottom(
                visible = showsJumpToLatest,
                onClick = follow::jumpToLatest,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(bottom = padding.calculateBottomPadding() + 8.dp)
            )
        }
    }

    AidenAgentSliderSheetHost(
        controller = agentSliderController,
        defaultModelRoute = composerDefaultModelRoute,
        recentModelRoutes = composerRecentModelRoutes
    )

    if (showsBackgroundJobs) {
        AidenBackgroundJobsSheet(
            state = backgroundJobs,
            canStop = connectionState == AidenConnectionState.CONNECTED &&
                coordinator.installationStore.activeInstallation?.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE) == true,
            onStop = { jobId -> scope.launch { backgroundJobs.stop(jobId, backgroundJobsTransport) } },
            onDismiss = { showsBackgroundJobs = false }
        )
    }
    when (progressSheet) {
        "tasks" -> taskProgress
            ?.takeIf { canReadTaskProgress && it.availability == AidenChatProgressAvailability.READY }
            ?.let { progress ->
                AidenTaskProgressSheet(progress = progress, onDismiss = { progressSheet = null })
            }
    }
    // Keep the restoration owner mounted before negotiation/roster hydration.
    // It withholds agent content until read access is authoritatively granted.
    val selected = selectedAgentRoster ?: currentAgentRoster ?: agentRosterHistory.firstOrNull()
    AidenAgentRosterSheet(
        requested = progressSheet == "agents",
        canRead = if (serverInfo == null) null else canReadAgentRoster,
        chatId = chatId,
        currentRoster = currentAgentRoster ?: selected,
        selectedRoster = selected,
        history = agentRosterHistory,
        onSelectTurn = { viewModel.selectAgentRosterTurn(it) },
        instanceId = coordinator.activeInstanceId,
        deviceId = coordinator.installationStore.activeInstallation?.deviceId,
        stopControl = { agent ->
            when {
                agent.agentId in interruptingAgentIds -> AidenAgentStopControl.STOPPING
                viewModel.canInterrupt(agent) -> AidenAgentStopControl.AVAILABLE
                else -> AidenAgentStopControl.HIDDEN
            }
        },
        onStop = { viewModel.interruptAgent(it) },
        onDismiss = { progressSheet = null }
    )
    selectTextFor?.let { text ->
        AidenSelectTextDialog(
            text = text,
            palette = palette,
            onAskAbout = if (viewModel.isReadOnlyPresentation) null else { selection -> viewModel.askAbout(selection) },
            onDismiss = { selectTextFor = null }
        )
    }

    visualViewerRequest?.let { request ->
        AidenVisualViewerScreen(
            request = request,
            chatId = chatId,
            hostIdentity = viewModel.visualDocumentHostIdentity,
            cache = viewModel.visualDocumentCache,
            fetch = viewModel::visualDocument,
            onShowImage = request.snapshot?.let { snapshot ->
                {
                    visualViewerRequest = null
                    visualSnapshotGallery = snapshot
                }
            },
            onAddToMessage = if (viewModel.isReadOnlyPresentation) null else ({ text: String ->
                visualViewerRequest = null
                viewModel.addVisualPrompt(text)
                Unit
            }),
            onDismiss = { visualViewerRequest = null }
        )
    }
    visualSnapshotGallery?.let { snapshot ->
        AidenAttachmentGallery(
            attachments = listOf(snapshot),
            initialPage = 0,
            loadData = viewModel::attachmentImageData,
            onDismiss = { visualSnapshotGallery = null }
        )
    }

    forkWithSummaryMessageId?.let { messageId ->
        AidenForkSummaryDialog(
            palette = palette,
            busy = isForking,
            onDismiss = { forkWithSummaryMessageId = null },
            onConfirm = { focus ->
                forkWithSummaryMessageId = null
                viewModel.fork(
                    messageId = messageId,
                    position = AidenChatForkPosition.AFTER,
                    withSummary = true,
                    summaryFocus = focus
                )
            }
        )
    }

    // The offer goes with the refusal: a new send, a success or a final failure closes the picker.
    LaunchedEffect(continueInNewChatOffer) {
        if (continueInNewChatOffer == null) showsContinueInNewChatPicker = false
    }
    val continueSource = chat
    if (showsContinueInNewChatPicker && continueInNewChatOffer != null && continueSource != null) {
        val workspaces by coordinator.workspaces.collectAsStateWithLifecycle()
        val archivedWorkspaceIds by coordinator.archiveStore.workspaceIDsByInstance.collectAsStateWithLifecycle()
        val instanceId = coordinator.activeInstanceId
        val destinations = remember(workspaces, archivedWorkspaceIds, instanceId, continueSource.workspaceId) {
            AidenContinueInNewChat.destinations(workspaces, continueSource.workspaceId) { workspaceId ->
                coordinator.archiveStore.isArchived(workspaceId, instanceId)
            }
        }
        AidenContinueInNewChatPicker(
            destinations = destinations,
            isContinuing = isForking,
            onPick = { workspace ->
                showsContinueInNewChatPicker = false
                viewModel.continueInNewChat(workspace.id)
            },
            onDismiss = { showsContinueInNewChatPicker = false }
        )
    }

}

private fun aidenBannerEnter(reduceMotion: Boolean): EnterTransition =
    expandVertically(AidenMotion.spatial(reduceMotion), expandFrom = Alignment.Bottom) +
        slideInVertically(AidenMotion.spatial(reduceMotion)) { it / 3 } +
        fadeIn(AidenMotion.nonSpatial(reduceMotion))

private fun aidenBannerExit(reduceMotion: Boolean): ExitTransition =
    shrinkVertically(AidenMotion.spatial(reduceMotion), shrinkTowards = Alignment.Bottom) +
        slideOutVertically(AidenMotion.spatial(reduceMotion)) { it / 3 } +
        fadeOut(AidenMotion.nonSpatial(reduceMotion))

private fun calculateClusterPosition(
    index: Int,
    messages: List<AidenChatMessage>
): MessageClusterPosition {
    val prevMsg = messages.getOrNull(index - 1)
    val nextMsg = messages.getOrNull(index + 1)
    val currRole = messages[index].role

    val isSameAsPrev = prevMsg?.role == currRole
    val isSameAsNext = nextMsg?.role == currRole

    return when {
        !isSameAsPrev && !isSameAsNext -> MessageClusterPosition.SINGLE
        !isSameAsPrev && isSameAsNext -> MessageClusterPosition.LAST
        isSameAsPrev && isSameAsNext -> MessageClusterPosition.MIDDLE
        else -> MessageClusterPosition.FIRST
    }
}

@Composable
private fun UserMessageRow(
    message: AidenChatMessage,
    position: MessageClusterPosition,
    footerRevealed: Boolean,
    onTapMessage: () -> Unit,
    onTouchFooter: () -> Unit,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    loadAttachmentImage: suspend (AidenMessageAttachment) -> ByteArray?,
    onCopy: (String) -> Unit,
    onOpenUrl: (String) -> Unit,
    onShare: (String) -> Unit,
    onSelectText: (String) -> Unit,
    onAskAbout: ((String) -> Unit)?,
    forkActions: AidenMessageForkActions? = null
) {
    val reduceMotion = aidenReduceMotion()
    val shape = when (position) {
        MessageClusterPosition.SINGLE -> RoundedCornerShape(20.dp, 20.dp, 4.dp, 20.dp)
        MessageClusterPosition.FIRST -> RoundedCornerShape(20.dp, 20.dp, 6.dp, 20.dp)
        MessageClusterPosition.MIDDLE -> RoundedCornerShape(20.dp, 6.dp, 6.dp, 20.dp)
        MessageClusterPosition.LAST -> RoundedCornerShape(20.dp, 6.dp, 20.dp, 20.dp)
    }

    val attachments = aidenVisibleMessageAttachments(message.attachments.orEmpty(), message.visuals.orEmpty())
    val imageAttachments = aidenEligibleImageAttachments(attachments)
    val imageIds = imageAttachments.mapTo(mutableSetOf()) { it.id }
    val fallbackAttachments = attachments.filterNot { it.id in imageIds }

    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.End,
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        if (message.text.isNotEmpty() || fallbackAttachments.isNotEmpty()) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.End
            ) {
                AidenMessageActionContainer(
                    onCopy = { onCopy(message.text) },
                    onShare = { onShare(message.text) },
                    onSelectText = { onSelectText(message.text) },
                    onAskAbout = onAskAbout?.let { ask -> { ask(message.text) } },
                    forkActions = forkActions,
                    onClick = onTapMessage
                ) {
                    Surface(
                        color = palette.accentFill.fill,
                        shape = shape,
                        modifier = Modifier.widthIn(max = 320.dp)
                    ) {
                        Column(modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp)) {
                            if (message.text.isNotEmpty()) {
                                AidenMarkdownView(
                                    content = message.text,
                                    palette = palette,
                                    onOpenUrl = onOpenUrl,
                                    isUser = true,
                                    onCopy = onCopy,
                                    selectable = false
                                )
                            }
                            fallbackAttachments.forEach { att ->
                                if (message.text.isNotEmpty()) Spacer(modifier = Modifier.height(6.dp))
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Icon(
                                        Icons.Default.Attachment,
                                        contentDescription = null,
                                        tint = palette.accentFill.content,
                                        modifier = Modifier.size(14.dp)
                                    )
                                    Spacer(modifier = Modifier.width(4.dp))
                                    Text(
                                        text = att.name,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = palette.accentFill.content,
                                        maxLines = 1
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
        if (imageAttachments.isNotEmpty()) {
            AidenMessageImageAttachments(
                attachments = imageAttachments,
                edge = AidenMessageMediaEdge.TRAILING,
                loadData = loadAttachmentImage
            )
        }
        if (message.isByVoice) {
            AidenVoiceInputLabel(palette = palette)
        }
        AnimatedVisibility(
            visible = footerRevealed,
            enter = aidenMessageFooterEnter(reduceMotion),
            exit = aidenMessageFooterExit(reduceMotion)
        ) {
            Box(modifier = Modifier.aidenMessageTapToReveal(message.id, onTouchFooter)) {
                AidenMessageFooter(
                    message = message,
                    palette = palette,
                    onCopy = if (message.text.isNotEmpty()) ({ onCopy(message.text) }) else null
                )
            }
        }
    }
}

@Composable
private fun AssistantMessageRow(
    message: AidenChatMessage,
    footerRevealed: Boolean,
    onTapMessage: () -> Unit,
    onTouchFooter: () -> Unit,
    isBotChat: Boolean,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    loadAttachmentImage: suspend (AidenMessageAttachment) -> ByteArray?,
    onCopy: (String) -> Unit,
    onShare: (String) -> Unit,
    onSelectText: (String) -> Unit,
    onAskAbout: ((String) -> Unit)?,
    onReadAloud: (() -> Unit)? = null,
    readAloudActive: Boolean = false,
    appControlsAvailable: Boolean = false,
    appControlsCanRespond: Boolean = false,
    appControlsCache: sbtbiswas.AidenOnTheGo.models.AidenAppControlCache? = null,
    loadAppControls: suspend (AidenAppControlPanel) -> AidenAppControlSnapshot,
    applyAppControl: suspend (AidenAppControlPanel, AidenAppControlOperation) -> AidenAppControlReceipt,
    appProposalsCache: sbtbiswas.AidenOnTheGo.models.AidenAppProposalCache? = null,
    loadAppProposal: (suspend (AidenAppProposalRef) -> AidenAppProposalView)? = null,
    respondAppProposal: (suspend (AidenAppProposalRef, AidenAppProposalDecision) -> AidenAppProposalView)? = null,
    onOpenUrl: (String) -> Unit,
    onOpenProducedFile: ((AidenProducedFile) -> Unit)? = null,
    forkActions: AidenMessageForkActions? = null,
    isPinnedToStreamingEdge: () -> Boolean = { false },
    /** Set while this message's generated image should play the one-shot arrival reveal. */
    imageArrivalRevealGenerationId: String? = null,
    onImageArrivalRevealed: (String) -> Unit = {},
    /** Opens a visual in the interactive viewer; null keeps snapshot taps on the image viewer. */
    onOpenVisual: ((AidenVisualViewerRequest) -> Unit)? = null,
    /** Loads a workspace HTML file for an inline produced-file preview. */
    loadWorkspaceHtml: suspend (String) -> AidenWorkspaceFileDocument? = { null },
    /** What this reply's run edited, on the chat's latest reply between runs; see AidenRunChanges. */
    runChanges: AidenRunChanges? = null,
    onReviewChanges: () -> Unit = {},
    /** Null without `git:write`: the card then offers Review alone. */
    onCommitChanges: (() -> Unit)? = null
) {
    val reduceMotion = aidenReduceMotion()
    val projection = if (isBotChat) {
        AidenBotReplyProjection.resolve(message.text, message.timeline, isActive = false)
    } else null

    val displayText = projection?.finalText ?: message.text
    val visuals = message.visuals.orEmpty()
    // Rows for the visuals that render. Without the viewer, an html visual with no
    // snapshot is left to its notice.
    val rowVisuals = aidenVisualsWithRows(message, viewerAvailable = onOpenVisual != null)
    val progressText = projection?.progressText ?: ""
    // Visual snapshots render inside their visual rows, never as ordinary attachments.
    val attachments = aidenVisibleMessageAttachments(message.attachments.orEmpty(), visuals)
    val eligibleImages = aidenEligibleImageAttachments(attachments, visuals)
    val imageIds = eligibleImages.mapTo(mutableSetOf()) { it.id }
    val fallbackAttachments = attachments.filterNot { it.id in imageIds }
    // Each image sits beneath the step that produced it; the rest trail the reply.
    val chronologicalRows = if (isBotChat) null else
        AidenChronologicalProjection.rows(message.text, message.reasoning.orEmpty(), message.timeline, rowVisuals, eligibleImages)
    val placedImageIds = chronologicalRows?.let(AidenChronologicalProjection::placedImageIds).orEmpty()
    // A settled run's reads, edits and commands fold into one line above its answer.
    val runFold = remember(chronologicalRows, message.id) {
        if (chronologicalRows == null || message.timeline?.status == AidenGenerationTimelineStatus.RUNNING) null
        else AidenRunFold.make(chronologicalRows, AidenTurnElapsed.completedSeconds(message), message.id)
    }
    val imageAttachments = eligibleImages.filterNot { it.id in placedImageIds }
    val revealAttachmentId = imageArrivalRevealGenerationId?.let {
        AidenImageGenerationPlaceholderState.arrivalRevealAttachmentId(message)
    }
    val renderImages: @Composable (List<AidenMessageAttachment>) -> Unit = { images ->
        AidenMessageImageAttachments(
            attachments = images,
            edge = AidenMessageMediaEdge.LEADING,
            loadData = loadAttachmentImage,
            revealAttachmentId = revealAttachmentId,
            onArrivalRevealed = { imageArrivalRevealGenerationId?.let(onImageArrivalRevealed) }
        )
    }
    val renderVisual: @Composable (AidenChatVisual) -> Unit = { visual ->
        AidenVisualRow(
            visual = visual,
            attachments = message.attachments.orEmpty(),
            loadAttachmentImage = loadAttachmentImage,
            palette = palette,
            onOpenInteractive = onOpenVisual
        )
    }

    Column(modifier = Modifier.fillMaxWidth()) {
        if (chronologicalRows != null) {
            AidenMessageActionContainer(
                onCopy = { onCopy(displayText) },
                onShare = { onShare(displayText) },
                onSelectText = { onSelectText(displayText) },
                onAskAbout = onAskAbout?.let { ask -> { ask(displayText) } },
                forkActions = forkActions,
                onClick = onTapMessage
            ) {
                AidenChronologicalTranscript(
                    rows = chronologicalRows,
                    active = false,
                    palette = palette,
                    stoppedStepIds = message.timeline?.userStoppedStepIds.orEmpty(),
                    onCopy = onCopy,
                    onOpenUrl = onOpenUrl,
                    onOpenProducedFile = onOpenProducedFile,
                    renderVisual = renderVisual,
                    renderImages = renderImages,
                    fold = runFold
                )
            }
        } else {
        if (!message.reasoning.isNullOrEmpty()) {
            AidenChronologicalReasoningCard(
                row = AidenChronologicalRow("legacy-reasoning-${message.id}",
                    AidenChronologicalRow.Kind.REASONING, message.reasoning),
                active = false,
                palette = palette
            )
            Spacer(modifier = Modifier.height(4.dp))
        }
        // Step Timeline items if present
        message.timeline?.let { timeline ->
            val activity = AidenAgentActivityPresentation.activityTimeline(timeline)
            if (activity.steps.isNotEmpty()) {
                AidenTimelineCollapsibleCard(
                    timeline = activity,
                    palette = palette,
                    isPinnedToStreamingEdge = isPinnedToStreamingEdge,
                    loadHtml = loadWorkspaceHtml,
                    onOpenProducedFile = onOpenProducedFile
                )
                Spacer(modifier = Modifier.height(4.dp))
            }
            timeline.steps.forEach { step ->
                step.questionnaireRecap?.let { recap ->
                    key(step.id) {
                        AidenQuestionnaireRecapStack(recap = recap, palette = palette)
                        Spacer(modifier = Modifier.height(8.dp))
                    }
                }
            }
            AidenAgentActivityPresentation.extractionSteps(timeline).forEach { step ->
                step.extractionRecap?.let { recap ->
                    key("extraction-${step.id}") {
                        AidenWebExtractRecapCard(recap = recap, palette = palette)
                        Spacer(modifier = Modifier.height(8.dp))
                    }
                }
            }
            AidenAgentActivityPresentation.recordingSteps(timeline).forEach { step ->
                step.recordingRecap?.let { recap ->
                    key("recording-${step.id}") {
                        AidenBrowserRecordingCard(recording = recap, palette = palette)
                        Spacer(modifier = Modifier.height(8.dp))
                    }
                }
            }
        }

        // Progress disclosure for bot chats
        if (progressText.isNotEmpty()) {
            var showProgress by remember { mutableStateOf(false) }
            Text(
                text = if (showProgress) stringResource(R.string.chat_progress_hide) else stringResource(R.string.chat_progress_show),
                style = MaterialTheme.typography.labelSmall,
                color = palette.accent,
                modifier = Modifier
                    .clickable { showProgress = !showProgress }
                    .padding(vertical = 2.dp)
            )
            if (showProgress) {
                Surface(
                    color = palette.raised.copy(alpha = 0.5f),
                    shape = MaterialTheme.shapes.small,
                    modifier = Modifier.fillMaxWidth().padding(bottom = 6.dp)
                ) {
                    Text(
                        text = progressText,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        modifier = Modifier.padding(8.dp)
                    )
                }
            }
        }

        // Assistant output reads as editorial content; only user messages are bubbled.
        if (displayText.isNotEmpty()) {
            AidenMessageActionContainer(
                onCopy = { onCopy(displayText) },
                onShare = { onShare(displayText) },
                onSelectText = { onSelectText(displayText) },
                onAskAbout = onAskAbout?.let { ask -> { ask(displayText) } },
                forkActions = forkActions,
                onClick = onTapMessage
            ) {
                Surface(
                    color = Color.Transparent,
                    shape = RoundedCornerShape(0.dp),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Column(modifier = Modifier.padding(horizontal = 2.dp, vertical = 8.dp)) {
                        AidenMarkdownView(
                            content = displayText,
                            palette = palette,
                            onOpenUrl = onOpenUrl,
                            onCopy = onCopy,
                            selectable = false
                        )
                    }
                }
            }
        }
        // Without a chronological timeline, visuals trail the reply in order.
        rowVisuals.forEach { visual ->
            key(visual.id) {
                Spacer(modifier = Modifier.height(8.dp))
                renderVisual(visual)
            }
        }
        }
        if (imageAttachments.isNotEmpty()) {
            Spacer(modifier = Modifier.height(10.dp))
            renderImages(imageAttachments)
        }
        fallbackAttachments.forEach { attachment ->
            Spacer(modifier = Modifier.height(8.dp))
            Surface(
                color = palette.raised,
                shape = MaterialTheme.shapes.medium
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp)
                ) {
                    Icon(
                        Icons.Default.Attachment,
                        contentDescription = null,
                        tint = palette.secondary,
                        modifier = Modifier.size(16.dp)
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(
                        text = attachment.name,
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.foreground,
                        maxLines = 1
                    )
                }
            }
        }
        message.appPanels.orEmpty().filter { it.isWireSafe }.forEach { panel ->
            key(panel.id) { appControlsCache?.let { NativeAppControlPanel(panel, appControlsAvailable, palette, it, loadAppControls, applyAppControl) } }
        }
        if (message.role == AidenChatRole.ASSISTANT) {
            message.appProposals.orEmpty().forEach { proposal ->
                key(proposal.id) {
                    if (appProposalsCache != null && loadAppProposal != null && respondAppProposal != null) {
                        NativeAppProposalCard(
                            proposal,
                            appControlsAvailable,
                            appControlsCanRespond,
                            palette,
                            appProposalsCache,
                            loadAppProposal,
                            respondAppProposal
                        )
                    }
                }
            }
        }
        // An html artifact whose visual has a row (a snapshot, or the viewer to open it) is
        // already shown; the rest stay "view on Mac".
        aidenUnsupportedHtmlArtifacts(message, viewerAvailable = onOpenVisual != null).forEach { artifact ->
            Spacer(modifier = Modifier.height(8.dp))
            Surface(
                color = palette.raised,
                shape = MaterialTheme.shapes.medium
            ) {
                Column(modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp)) {
                    Text(
                        text = artifact.title,
                        style = MaterialTheme.typography.labelLarge,
                        color = palette.foreground,
                    )
                    Spacer(modifier = Modifier.height(4.dp))
                    Text(
                        text = stringResource(R.string.chat_artifact_unsupported),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                    )
                }
            }
        }
        if (message.role == AidenChatRole.ASSISTANT && message.outcome != null) {
            Spacer(modifier = Modifier.height(8.dp))
            AidenMessageOutcomeView(
                outcome = message.outcome,
                palette = palette,
                modifier = Modifier.aidenMessageTapToReveal(message.id, onTapMessage)
            )
        }
        if (runChanges != null) {
            Spacer(modifier = Modifier.height(10.dp))
            AidenRunChangesCard(
                changes = runChanges,
                palette = palette,
                onReview = onReviewChanges,
                onCommit = onCommitChanges
            )
        }
        AnimatedVisibility(
            visible = footerRevealed,
            enter = aidenMessageFooterEnter(reduceMotion),
            exit = aidenMessageFooterExit(reduceMotion)
        ) {
            Box(modifier = Modifier.aidenMessageTapToReveal(message.id, onTouchFooter)) {
                AidenMessageFooter(
                    message = message,
                    palette = palette,
                    onCopy = if (displayText.isNotEmpty()) ({ onCopy(displayText) }) else null,
                    onReadAloud = onReadAloud,
                    readAloudActive = readAloudActive,
                    // The fold's line already says how long the run worked.
                    showsWorkedFor = runFold == null
                )
            }
        }

    }
}

/** What a visual row shows: the Mac's snapshot when the message carries it, and [text] beneath or alone. */
@Immutable
internal data class AidenVisualDisplay(val snapshot: AidenMessageAttachment?, val text: String?)

/**
 * The snapshot when the visual names a usable image on its message; then the
 * fallback text (beneath the snapshot, or alone); the title alone when neither.
 */
internal fun aidenVisualDisplay(visual: AidenChatVisual, attachments: List<AidenMessageAttachment>): AidenVisualDisplay {
    val snapshot = visual.snapshotAttachmentId?.let { id ->
        attachments.singleOrNull { it.id == id }?.takeIf(::aidenIsEligibleImage)
    }
    val fallback = visual.fallbackText?.takeIf { it.isNotBlank() }
    return AidenVisualDisplay(snapshot, fallback ?: if (snapshot == null) visual.title else null)
}

/**
 * The html artifacts that still need the "view in Aiden Agent" notice: those
 * without an html visual this message can show, by its snapshot or, when the
 * Mac offers the visual viewer ([viewerAvailable]), interactively.
 */
internal fun aidenUnsupportedHtmlArtifacts(message: AidenChatMessage, viewerAvailable: Boolean): List<AidenHtmlArtifact> {
    val attachments = message.attachments.orEmpty()
    val shown = message.visuals.orEmpty()
        .filter { it.kind == AidenChatVisual.KIND_HTML && aidenVisualHasRow(it, attachments, viewerAvailable) }
        .mapTo(HashSet()) { it.id }
    return message.htmlArtifacts.orEmpty().filterNot { it.id in shown }
}

/**
 * Whether [visual] gets its own row. An html visual gets one when the message
 * carries its usable snapshot, or when the Mac offers the visual viewer
 * ([viewerAvailable]): its title row then carries Open interactive. Otherwise it
 * has nothing to show beyond its title, which the "view in Aiden Agent" notice
 * already carries, so only that notice represents it. ui visuals always get a
 * row (snapshot, else fallback text, else title).
 */
internal fun aidenVisualHasRow(
    visual: AidenChatVisual,
    attachments: List<AidenMessageAttachment>,
    viewerAvailable: Boolean
): Boolean =
    visual.kind != AidenChatVisual.KIND_HTML || viewerAvailable ||
        aidenVisualDisplay(visual, attachments).snapshot != null

/** The message's visuals that render as rows, in reply order. */
internal fun aidenVisualsWithRows(message: AidenChatMessage, viewerAvailable: Boolean): List<AidenChatVisual> {
    val attachments = message.attachments.orEmpty()
    return message.visuals.orEmpty().filter { aidenVisualHasRow(it, attachments, viewerAvailable) }
}

private const val VISUAL_FALLBACK_COLLAPSED_LINES = 6

/**
 * One inline visual of a committed reply. Phones show the Mac's snapshot,
 * described by the visual's title, with any fallback text beneath; without a
 * snapshot, the fallback text alone; with neither, the title. Without a
 * snapshot, [onOpenInteractive] adds an Open interactive action beneath.
 */
@Composable
internal fun AidenVisualRow(
    visual: AidenChatVisual,
    attachments: List<AidenMessageAttachment>,
    loadAttachmentImage: suspend (AidenMessageAttachment) -> ByteArray?,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    modifier: Modifier = Modifier,
    /** Set when the Mac serves interactive visuals (revision 35); tapping the snapshot opens it. */
    onOpenInteractive: ((AidenVisualViewerRequest) -> Unit)? = null
) {
    val display = remember(visual, attachments) { aidenVisualDisplay(visual, attachments) }
    val snapshot = display.snapshot
    // In a chat screen that draws visuals live, the row shows the page itself
    // once it has drawn, until it fails and falls back to the snapshot or text.
    val inlineHost = LocalAidenInlineVisualHost.current
    if (inlineHost != null && onOpenInteractive != null && inlineHost.slots.state(visual.id).isAvailable) {
        Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            AidenInlineLiveVisual(
                visual = visual,
                snapshot = snapshot,
                loadAttachmentImage = loadAttachmentImage,
                host = inlineHost,
                onOpenInteractive = { onOpenInteractive(AidenVisualViewerRequest(visual = visual, snapshot = snapshot)) }
            )
            visual.fallbackText?.takeIf { it.isNotBlank() }?.let {
                AidenVisualFallbackText(text = it, visualId = visual.id, palette = palette)
            }
        }
        return
    }
    if (snapshot != null) {
        Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            AidenVisualSnapshotImage(
                attachment = snapshot,
                title = visual.title,
                wide = visual.layout == AidenChatVisual.LAYOUT_WIDE,
                loadData = loadAttachmentImage,
                onOpenInteractive = onOpenInteractive?.let { open ->
                    { open(AidenVisualViewerRequest(visual = visual, snapshot = snapshot)) }
                }
            )
            display.text?.let { AidenVisualFallbackText(text = it, visualId = visual.id, palette = palette) }
        }
        return
    }
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Surface(color = palette.raised, shape = MaterialTheme.shapes.medium) {
            Column(modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp)) {
                val fallback = display.text.takeUnless { visual.fallbackText.isNullOrBlank() }
                if (fallback != null) {
                    AidenVisualFallbackText(text = fallback, visualId = visual.id, palette = palette)
                } else {
                    Text(text = visual.title, style = MaterialTheme.typography.labelLarge, color = palette.foreground)
                }
            }
        }
        if (onOpenInteractive != null) {
            AidenVisualOpenInteractiveButton(
                title = visual.title,
                palette = palette,
                onClick = { onOpenInteractive(AidenVisualViewerRequest(visual = visual, snapshot = null)) }
            )
        }
    }
}

/** The text action under a snapshot-less visual that opens it in the interactive viewer. */
@Composable
private fun AidenVisualOpenInteractiveButton(
    title: String,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    onClick: () -> Unit
) {
    val label = stringResource(R.string.chat_visual_open_interactive)
    val description = stringResource(R.string.chat_visual_open_interactive_described, title)
    Text(
        text = label,
        style = MaterialTheme.typography.labelMedium,
        color = palette.accent,
        modifier = Modifier
            .minimumInteractiveComponentSize()
            .clickable(onClickLabel = label, role = Role.Button, onClick = onClick)
            .semantics { contentDescription = description }
            .padding(vertical = 4.dp)
    )
}

@Composable
private fun AidenVisualFallbackText(
    text: String,
    visualId: String,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette
) {
    var expanded by rememberSaveable(visualId) { mutableStateOf(false) }
    var overflows by remember(text) { mutableStateOf(false) }
    val reduceMotion = aidenReduceMotion()
    Column(modifier = Modifier.animateContentSize(AidenMotion.spatial(reduceMotion))) {
        Text(
            text = text,
            style = MaterialTheme.typography.bodySmall,
            color = palette.secondary,
            maxLines = if (expanded) Int.MAX_VALUE else VISUAL_FALLBACK_COLLAPSED_LINES,
            overflow = TextOverflow.Ellipsis,
            onTextLayout = { layout -> if (!expanded) overflows = layout.hasVisualOverflow }
        )
        if (overflows || expanded) {
            Text(
                text = stringResource(if (expanded) R.string.chat_visual_show_less else R.string.chat_visual_show_more),
                style = MaterialTheme.typography.labelMedium,
                color = palette.accent,
                modifier = Modifier
                    .minimumInteractiveComponentSize()
                    .clickable(role = Role.Button) { expanded = !expanded }
                    .padding(vertical = 4.dp)
            )
        }
    }
}

@Composable
internal fun ActiveStreamingCard(
    liveText: String,
    reasoning: String,
    tools: List<AidenLiveTool>,
    activityTimeline: AidenGenerationTimeline?,
    isBotChat: Boolean,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    onCopyMessage: (String) -> Unit = {},
    onOpenMessageUrl: (String) -> Unit = {},
    onOpenProducedFile: ((AidenProducedFile) -> Unit)? = null,
    liveStart: java.time.Instant? = null,
    isWaitingForNetwork: Boolean = false,
    pendingApprovalToolName: String? = null,
    // False once the run ended and the card waits for the final message to replace it.
    isActive: Boolean = true
) {
    val reasoningActive = reasoning.isNotEmpty() && (
        AidenAgentActivityPresentation.hasActiveThinkingStep(activityTimeline) ||
            (activityTimeline == null && liveText.isEmpty())
        )
    val visualizingLabel = AidenAgentActivityPresentation.visualizingLabel(activityTimeline)
    val imagePlaceholders = remember(activityTimeline) { AidenImageGenerationPlaceholderState.items(activityTimeline) }
    val chronologicalRows = remember(isBotChat, liveText, reasoning, activityTimeline) {
        if (isBotChat) null else AidenChronologicalProjection.rows(
            liveText, reasoning, activityTimeline, imageSlots = imagePlaceholders.map { it.id }
        )
    }
    // Placeholders sit beneath their step, like the image each becomes; the rest follow the reply.
    val placedImageSlots = chronologicalRows?.let(AidenChronologicalProjection::placedImageSlots).orEmpty()
    // Without chronological rows, the timeline still lists the calls and their recaps.
    val fallbackToolSteps = AidenAgentActivityPresentation.liveToolSteps(activityTimeline)
    val fallbackQuestionnaires = AidenAgentActivityPresentation.questionnaireSteps(activityTimeline)
    val fallbackExtractions = AidenAgentActivityPresentation.extractionSteps(activityTimeline)
    val fallbackRecordings = AidenAgentActivityPresentation.recordingSteps(activityTimeline)
    val showsLiveToolRows = AidenAgentActivityPresentation.showsLiveToolRows(tools, activityTimeline)
    val fallbackShowsActivity = fallbackToolSteps.isNotEmpty() || fallbackQuestionnaires.isNotEmpty() || showsLiveToolRows
    // Recaps that already sprang in during this reply. The card moves between the
    // fallback and the chronological rows as the text catches up, and must not replay.
    val enteredRecaps = remember { mutableSetOf<String>() }

    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerLow,
        shape = MaterialTheme.shapes.large,
        modifier = Modifier
            .fillMaxWidth()
    ) {
        Column(modifier = Modifier.padding(14.dp)) {
            if (liveStart != null) {
                AidenLiveElapsedLabel(start = liveStart, palette = palette)
                Spacer(modifier = Modifier.height(6.dp))
            }
            if (chronologicalRows != null) {
                AidenChronologicalTranscript(
                    rows = chronologicalRows,
                    active = isActive,
                    palette = palette,
                    stoppedStepIds = activityTimeline?.userStoppedStepIds.orEmpty(),
                    live = true,
                    onCopy = onCopyMessage,
                    onOpenUrl = onOpenMessageUrl,
                    onOpenProducedFile = onOpenProducedFile,
                    renderImageSlot = { call ->
                        AidenImageGenerationPlaceholderList(imagePlaceholders.filter { it.id == call }, palette)
                    },
                    enteredRecaps = enteredRecaps
                )
                AidenImageGenerationPlaceholderList(imagePlaceholders.filterNot { it.id in placedImageSlots }, palette)
                if (visualizingLabel != null && chronologicalRows.none { row ->
                    row.kind == AidenChronologicalRow.Kind.TOOL &&
                        row.steps.any { it.toolName == "render_artifact" && it.isActive }
                }) {
                    Spacer(modifier = Modifier.height(8.dp))
                    AidenActivityShimmerLabel(
                        label = visualizingLabel,
                        active = true,
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.secondary
                    )
                }
            } else {
            // Reasoning
            if (reasoning.isNotEmpty()) {
                AidenActivityShimmerLabel(
                    label = AidenAgentActivityPresentation.reasoningLabel(
                        activityTimeline,
                        active = reasoningActive
                    ),
                    active = reasoningActive,
                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                    color = palette.secondary
                )
                Spacer(modifier = Modifier.height(6.dp))
                Surface(
                    color = palette.canvas.copy(alpha = 0.7f),
                    shape = MaterialTheme.shapes.small,
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Text(
                        text = reasoning,
                        style = MaterialTheme.typography.bodySmall,
                        fontFamily = FontFamily.Monospace,
                        color = palette.secondary,
                        modifier = Modifier.padding(10.dp)
                    )
                }
                Spacer(modifier = Modifier.height(10.dp))
            }

            // Tool activity: the timeline's calls once it has any, else the stream's live rows.
            if (fallbackToolSteps.isNotEmpty()) {
                AidenToolStepsCard(
                    steps = fallbackToolSteps,
                    active = true,
                    palette = palette,
                    stoppedStepIds = activityTimeline?.userStoppedStepIds.orEmpty(),
                    groupKey = activityTimeline?.generationId ?: "live_fallback",
                    onOpenProducedFile = onOpenProducedFile
                )
                Spacer(modifier = Modifier.height(8.dp))
            } else if (showsLiveToolRows) {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    for (tool in tools) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            AidenActivityMark(
                                mark = aidenActivityMarkForTool(
                                    toolName = tool.name,
                                    awaitingApproval = tool.status == null && tool.name == pendingApprovalToolName
                                ),
                                size = 16.dp,
                                // Finished tools freeze, as terminal marks do on desktop.
                                active = tool.status == null,
                                color = palette.foreground
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = tool.name,
                                style = MaterialTheme.typography.bodySmall,
                                fontWeight = FontWeight.Medium,
                                color = palette.foreground
                            )
                        }
                    }
                }
                Spacer(modifier = Modifier.height(8.dp))
            }
            AidenImageGenerationPlaceholderList(imagePlaceholders, palette)

            fallbackQuestionnaires.forEach { step ->
                step.questionnaireRecap?.let { recap ->
                    key(step.id) {
                        val firstAppearance = remember { enteredRecaps.add(step.id) }
                        AidenQuestionnaireRecapStack(recap = recap, palette = palette, animateEntrance = firstAppearance)
                        Spacer(modifier = Modifier.height(8.dp))
                    }
                }
            }
            fallbackExtractions.forEach { step ->
                step.extractionRecap?.let { recap ->
                    key("extraction-${step.id}") {
                        AidenWebExtractRecapCard(recap = recap, palette = palette)
                        Spacer(modifier = Modifier.height(8.dp))
                    }
                }
            }
            fallbackRecordings.forEach { step ->
                step.recordingRecap?.let { recap ->
                    key("recording-${step.id}") {
                        AidenBrowserRecordingCard(recording = recap, palette = palette)
                        Spacer(modifier = Modifier.height(8.dp))
                    }
                }
            }

            if (visualizingLabel != null && fallbackToolSteps.none {
                it.toolName == AidenAgentActivityPresentation.RENDER_ARTIFACT_TOOL_NAME && it.isActive
            }) {
                Surface(
                    color = palette.raised,
                    shape = MaterialTheme.shapes.medium,
                    modifier = Modifier.fillMaxWidth()
                ) {
                    AidenActivityShimmerLabel(
                        label = visualizingLabel,
                        active = true,
                        style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                        color = palette.secondary,
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp)
                    )
                }
                Spacer(modifier = Modifier.height(8.dp))
            }

            // Live streaming text with blinking cursor
            if (liveText.isNotEmpty()) {
                val projection = if (isBotChat) {
                    AidenBotReplyProjection.resolve(liveText, activityTimeline, isActive = true)
                } else null

                val textToShow = projection?.progressText?.ifEmpty { liveText } ?: liveText

                AidenStreamingRichText(
                    text = textToShow,
                    palette = palette,
                    showCursor = isActive,
                    onCopy = onCopyMessage,
                    onOpenUrl = onOpenMessageUrl
                )
            }
            if (!isWaitingForNetwork && liveText.isEmpty() && reasoning.isEmpty() && !fallbackShowsActivity && visualizingLabel == null) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    AidenActivityMark(
                        mark = AidenActivityMarkKind.TRI_STEP,
                        size = 20.dp,
                        color = palette.foreground
                    )
                    Spacer(modifier = Modifier.width(10.dp))
                    Text(
                        text = stringResource(R.string.chat_working),
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.Medium,
                        color = palette.secondary
                    )
                }
            }
            }
            // Chronological and fallback transcripts both show the pause,
            // after whatever content the run already produced.
            if (isWaitingForNetwork) {
                if (!chronologicalRows.isNullOrEmpty() || liveText.isNotEmpty() || reasoning.isNotEmpty() || fallbackShowsActivity) {
                    Spacer(modifier = Modifier.height(8.dp))
                }
                // A paused run, not an error: neutral copy and icon, no banner.
                val waitingDescription = stringResource(R.string.chat_waiting_network_cd)
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.semantics(mergeDescendants = true) {
                        contentDescription = waitingDescription
                    }
                ) {
                    Icon(
                        Icons.Default.WifiOff,
                        contentDescription = null,
                        tint = palette.secondary,
                        modifier = Modifier.size(18.dp)
                    )
                    Spacer(modifier = Modifier.width(10.dp))
                    Text(
                        text = stringResource(R.string.chat_waiting_network),
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.Medium,
                        color = palette.secondary
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenChronologicalTranscript(
    rows: List<AidenChronologicalRow>,
    active: Boolean,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    // Tool calls the person ended with Stop; see AidenGenerationTimeline.isStoppedByUser.
    stoppedStepIds: Set<String> = emptySet(),
    // The live card renders its text in streaming chunks; a settled one is one message.
    live: Boolean = active,
    onCopy: (String) -> Unit,
    onOpenUrl: (String) -> Unit,
    onOpenProducedFile: ((AidenProducedFile) -> Unit)? = null,
    renderVisual: @Composable (AidenChatVisual) -> Unit = {},
    // A settled message's images beneath their step; the live reply has none.
    renderImages: @Composable (List<AidenMessageAttachment>) -> Unit = {},
    // A live generate_image placeholder beneath its step.
    renderImageSlot: @Composable (String) -> Unit = {},
    // Step ids of recaps already shown in this live reply; null for a settled message.
    enteredRecaps: MutableSet<String>? = null,
    // A settled run's work folded into one line above the answer; see AidenRunFold.
    fold: AidenRunFold? = null
) {
    val lastTextId = rows.lastOrNull { it.kind == AidenChronologicalRow.Kind.TEXT }?.id
    val renderRow: @Composable (AidenChronologicalRow) -> Unit = { row ->
            key(row.id) {
                when (row.kind) {
                    AidenChronologicalRow.Kind.TEXT -> {
                        if (live) {
                            AidenStreamingRichText(
                                text = row.text,
                                palette = palette,
                                showCursor = active && row.id == lastTextId,
                                onCopy = onCopy,
                                onOpenUrl = onOpenUrl
                            )
                        } else {
                            AidenMarkdownView(
                                content = row.text,
                                palette = palette,
                                onOpenUrl = onOpenUrl,
                                onCopy = onCopy,
                                selectable = false
                            )
                        }
                    }
                    AidenChronologicalRow.Kind.REASONING -> {
                        val step = row.steps.firstOrNull()
                        AidenChronologicalReasoningCard(
                            row = row,
                            active = active && step?.finishedAt == null,
                            palette = palette
                        )
                    }
                    AidenChronologicalRow.Kind.TOOL -> {
                        AidenToolStepsCard(
                            steps = row.steps,
                            active = active,
                            palette = palette,
                            stoppedStepIds = stoppedStepIds,
                            groupKey = row.id,
                            onOpenProducedFile = onOpenProducedFile
                        )
                    }
                    AidenChronologicalRow.Kind.QUESTIONNAIRE -> {
                        row.questionnaire?.let { recap ->
                            val firstAppearance = remember {
                                row.steps.firstOrNull()?.id?.let { enteredRecaps?.add(it) } == true
                            }
                            AidenQuestionnaireRecapStack(recap = recap, palette = palette, animateEntrance = firstAppearance)
                        }
                    }
                    AidenChronologicalRow.Kind.EXTRACTION -> {
                        row.extraction?.let { recap -> AidenWebExtractRecapCard(recap = recap, palette = palette) }
                    }
                    AidenChronologicalRow.Kind.RECORDING -> {
                        row.recording?.let { recap -> AidenBrowserRecordingCard(recording = recap, palette = palette) }
                    }
                    AidenChronologicalRow.Kind.VISUAL -> row.visual?.let { renderVisual(it) }
                    AidenChronologicalRow.Kind.IMAGES -> renderImages(row.images)
                    AidenChronologicalRow.Kind.IMAGE_SLOT -> row.imageSlot?.let { renderImageSlot(it) }
                }
            }
    }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (fold == null) {
            aidenGroupChronologicalRows(rows).forEach { renderRow(it) }
        } else {
            // Collapsed by default; the reader's choice survives the list recycling the row.
            var expanded by rememberSaveable(fold.id) { mutableStateOf(false) }
            val reduceMotion = aidenReduceMotion()
            AidenRunFoldHeader(fold = fold, expanded = expanded, onToggle = { expanded = !expanded }, palette = palette)
            AnimatedVisibility(
                visible = expanded,
                enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)) + expandVertically(AidenMotion.spatial(reduceMotion)),
                exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)) + shrinkVertically(AidenMotion.spatial(reduceMotion))
            ) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.padding(start = 8.dp)
                ) {
                    aidenGroupChronologicalRows(fold.folded).forEach { renderRow(it) }
                }
            }
            aidenGroupChronologicalRows(fold.rest).forEach { renderRow(it) }
        }
    }
}

/** Pure formatter for failed/cancelled assistant message outcomes, matching iOS. */
internal data class AidenMessageOutcomePresentation(
    val title: String,
    val detail: String?,
    @param:StringRes val titleRes: Int,
    @param:StringRes val detailRes: Int?,
    val isFailure: Boolean
) {
    companion object {
        fun from(outcome: AidenMessageOutcome): AidenMessageOutcomePresentation {
            if (outcome.status != AidenMessageOutcomeStatus.FAILED) {
                return AidenMessageOutcomePresentation(
                    title = "Response cancelled",
                    detail = null,
                    titleRes = R.string.chat_outcome_cancelled_title,
                    detailRes = null,
                    isFailure = false
                )
            }
            val (detail, detailRes) = when (outcome.category) {
                "network" -> "Aiden could not reach the model provider." to R.string.chat_outcome_detail_network
                "timeout" -> "The model provider took too long to respond." to R.string.chat_outcome_detail_timeout
                "service_unavailable" -> "The model provider is temporarily unavailable." to R.string.chat_outcome_detail_service_unavailable
                "rate_limit" -> "The model provider is receiving too many requests. Try again shortly." to R.string.chat_outcome_detail_rate_limit
                "authentication" -> "The model provider rejected its credentials. Check Provider Settings in Aiden Agent on your computer." to R.string.chat_outcome_detail_authentication
                "quota" -> "The model provider account has no available quota." to R.string.chat_outcome_detail_quota
                "invalid_request" -> "The model provider could not accept this request. For a Bot, change its model in Edit Bot; for a Workspace chat, use the composer." to R.string.chat_outcome_detail_invalid_request
                "context_window" -> "This conversation is too large for the selected model." to R.string.chat_outcome_detail_context_window
                "output_limit" -> "The model reached its response limit before it could finish." to R.string.chat_outcome_detail_output_limit
                "interrupted" -> "The response was interrupted before it could finish." to R.string.chat_outcome_detail_interrupted
                "context_management" -> "Aiden could not prepare this conversation for the selected model." to R.string.chat_outcome_detail_context_management
                else -> "The model provider could not complete this response." to R.string.chat_outcome_detail_fallback
            }
            return AidenMessageOutcomePresentation(
                title = "Generation failed",
                detail = detail,
                titleRes = R.string.chat_outcome_failed_title,
                detailRes = detailRes,
                isFailure = true
            )
        }
    }
}

/** Tinted outcome card rendered beneath failed or cancelled assistant replies. */
@Composable
internal fun AidenMessageOutcomeView(
    outcome: AidenMessageOutcome,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    modifier: Modifier = Modifier
) {
    val presentation = remember(outcome) { AidenMessageOutcomePresentation.from(outcome) }
    val background = if (presentation.isFailure) palette.danger.copy(alpha = 0.08f) else palette.raised
    val iconTint = if (presentation.isFailure) palette.danger else palette.secondary
    Surface(
        color = background,
        shape = RoundedCornerShape(12.dp),
        modifier = modifier
            .fillMaxWidth()
            .semantics(mergeDescendants = true) {}
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(9.dp),
            verticalAlignment = Alignment.Top,
            modifier = Modifier.padding(10.dp)
        ) {
            Icon(
                imageVector = if (presentation.isFailure) Icons.Default.Warning else Icons.Default.StopCircle,
                contentDescription = null,
                tint = iconTint,
                modifier = Modifier.size(16.dp).padding(top = 1.dp)
            )
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(
                    text = stringResource(presentation.titleRes),
                    style = MaterialTheme.typography.labelMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground
                )
                presentation.detailRes?.let { detailRes ->
                    Text(
                        text = stringResource(detailRes),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                }
            }
        }
    }
}

/**
 * Tap-to-reveal coordinator for message footers: at most one message reveals its
 * footer at a time, tapping it again or tapping empty transcript hides it, and a
 * message actively being read aloud stays pinned open.
 */
internal class AidenMessageFooterReveal(
    private val clock: () -> Long = { 0L }
) {
    var shownMessageId by mutableStateOf<String?>(null)
        private set

    private var touchClaimedAtMs: Long? = null

    fun shows(messageId: String, readingAloud: Boolean = false): Boolean =
        readingAloud || shownMessageId == messageId

    fun tapMessage(messageId: String, nowMs: Long = clock()) {
        touchClaimedAtMs = nowMs
        shownMessageId = if (shownMessageId == messageId) null else messageId
    }

    fun touchFooter(nowMs: Long = clock()) {
        touchClaimedAtMs = nowMs
    }

    fun tapTranscript(nowMs: Long = clock()) {
        val claimed = touchClaimedAtMs
        touchClaimedAtMs = null
        if (claimed != null && abs(nowMs - claimed) <= SAME_TAP_MS) return
        shownMessageId = null
    }

    companion object {
        const val SAME_TAP_MS = 350L
    }
}

private fun aidenMessageFooterEnter(reduceMotion: Boolean): EnterTransition =
    if (reduceMotion) EnterTransition.None
    else expandVertically(AidenMotion.spatial(false), expandFrom = Alignment.Top) +
        fadeIn(AidenMotion.nonSpatial(false))

private fun aidenMessageFooterExit(reduceMotion: Boolean): ExitTransition =
    if (reduceMotion) ExitTransition.None
    else shrinkVertically(AidenMotion.spatial(false), shrinkTowards = Alignment.Top) +
        fadeOut(AidenMotion.nonSpatial(false))

private fun Modifier.aidenMessageTapToReveal(
    key: Any,
    onTap: () -> Unit,
    pass: PointerEventPass = PointerEventPass.Initial
): Modifier =
    pointerInput(key, pass, onTap) {
        val slop = viewConfiguration.touchSlop
        val longPressMs = viewConfiguration.longPressTimeoutMillis
        awaitPointerEventScope {
            while (true) {
                val first = awaitPointerEvent(pass)
                val down = first.changes.firstOrNull { it.pressed && !it.previousPressed } ?: continue
                if (first.changes.count { it.pressed } != 1) continue
                val downId = down.id
                val startPos = down.position
                val startTime = down.uptimeMillis
                var cancelled = false
                while (true) {
                    val event = awaitPointerEvent(pass)
                    if (event.changes.count { it.pressed } > 1) {
                        cancelled = true
                    }
                    val change = event.changes.firstOrNull { it.id == downId } ?: break
                    val distance = hypot(
                        (change.position.x - startPos.x).toDouble(),
                        (change.position.y - startPos.y).toDouble()
                    )
                    if (distance > slop) {
                        cancelled = true
                    }
                    if (!change.pressed) {
                        if (!cancelled && (change.uptimeMillis - startTime) < longPressMs) {
                            onTap()
                        }
                        break
                    }
                }
            }
        }
    }

/** Builds a safe `./relative` workspace link for any produced file, or null when ineligible. */
internal fun aidenProducedFileWorkspaceReference(file: AidenProducedFile): String? {
    val hex = "0123456789ABCDEF"
    val encoded = buildString {
        for (byte in file.relativePath.toByteArray(Charsets.UTF_8)) {
            val value = byte.toInt() and 0xFF
            val ch = value.toChar()
            if (ch in 'a'..'z' || ch in 'A'..'Z' || ch in '0'..'9' || ch in "-._~/") {
                append(ch)
            } else {
                append('%')
                append(hex[value ushr 4])
                append(hex[value and 0x0F])
            }
        }
    }
    val raw = "./$encoded"
    return raw.takeIf { AidenWorkspaceFileLink.path(it) == file.relativePath }
}

/** Merges consecutive chronological tool rows (unless awaiting approval) into one collapsible run. */
internal fun aidenGroupChronologicalRows(rows: List<AidenChronologicalRow>): List<AidenChronologicalRow> {
    if (rows.size < 2) return rows
    val result = ArrayList<AidenChronologicalRow>(rows.size)
    var pendingToolRow: AidenChronologicalRow? = null
    fun flush() {
        pendingToolRow?.let { result.add(it) }
        pendingToolRow = null
    }
    for (row in rows) {
        val isGroupableTool = row.kind == AidenChronologicalRow.Kind.TOOL &&
            row.steps.none { it.status == AidenAgentStepStatus.AWAITING_APPROVAL }
        if (isGroupableTool) {
            val existing = pendingToolRow
            pendingToolRow = if (existing == null) row else existing.copy(steps = existing.steps + row.steps)
        } else {
            flush()
            result.add(row)
        }
    }
    flush()
    return result
}

/** Pure summary metadata for a collapsible chronological tool step group. */
internal data class AidenToolStepGroupSummary(
    val summary: String,
    val stepCount: Int,
    val failureCount: Int,
    val isRunning: Boolean,
    val runningLine: String?,
    val shouldCollapse: Boolean
) {
    val hasFailure: Boolean get() = failureCount > 0

    companion object {
        const val MINIMUM_COLLAPSE_STEPS = 2

        fun from(
            steps: List<AidenAgentStep>,
            active: Boolean,
            stoppedStepIds: Set<String> = emptySet()
        ): AidenToolStepGroupSummary {
            val isRunning = active && steps.any { it.isActive }
            val summary = AidenAgentActivityPresentation.summary(
                AidenGenerationTimeline(
                    version = 3,
                    generationId = "",
                    status = if (isRunning) AidenGenerationTimelineStatus.RUNNING else AidenGenerationTimelineStatus.COMPLETED,
                    startedAt = 0.0,
                    steps = steps
                )
            )
            val failureCount = steps.count { it.status == AidenAgentStepStatus.FAILED }
            val runningStep = if (isRunning) {
                steps.lastOrNull { it.isActive } ?: steps.lastOrNull()
            } else null
            val runningLine = runningStep?.let {
                AidenAgentActivityPresentation.line(it, stoppedByUser = it.id in stoppedStepIds)
            }
            val shouldCollapse = steps.size >= MINIMUM_COLLAPSE_STEPS &&
                steps.none { it.status == AidenAgentStepStatus.AWAITING_APPROVAL }
            return AidenToolStepGroupSummary(
                summary = summary,
                stepCount = steps.size,
                failureCount = failureCount,
                isRunning = isRunning,
                runningLine = runningLine,
                shouldCollapse = shouldCollapse
            )
        }
    }
}

/**
 * A run of tool calls: collapses multi-step runs into a calm summary row (step count,
 * failure badge if any, rotating chevron, running-step preview); expanded rows display
 * clickable `File <op> · <name>` for any produced file plus monospace `+additions −deletions`.
 */
@Composable
private fun AidenToolStepsCard(
    steps: List<AidenAgentStep>,
    active: Boolean,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    stoppedStepIds: Set<String> = emptySet(),
    groupKey: String = steps.firstOrNull()?.id ?: "tool_steps",
    onOpenProducedFile: ((AidenProducedFile) -> Unit)? = null
) {
    val reduceMotion = aidenReduceMotion()
    val groupSummary = remember(steps, active, stoppedStepIds) {
        AidenToolStepGroupSummary.from(steps, active, stoppedStepIds)
    }
    if (!groupSummary.shouldCollapse) {
        Surface(color = palette.raised, shape = MaterialTheme.shapes.medium, modifier = Modifier.fillMaxWidth()) {
            Column(
                verticalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp)
            ) {
                steps.forEach { step ->
                    key(step.id) {
                        AidenToolStepRow(
                            step = step,
                            active = active,
                            stoppedByUser = step.id in stoppedStepIds,
                            palette = palette,
                            onOpenProducedFile = onOpenProducedFile
                        )
                    }
                }
            }
        }
        return
    }

    var userExpanded by rememberSaveable(groupKey) { mutableStateOf<Boolean?>(null) }
    val expanded = userExpanded ?: groupSummary.hasFailure
    val chevronRotation by animateFloatAsState(
        targetValue = if (expanded) 90f else 0f,
        animationSpec = AidenMotion.spatial(reduceMotion),
        label = "tool_steps_chevron"
    )
    val stateLabel = stringResource(if (expanded) R.string.state_expanded else R.string.state_collapsed)
    val toggleHint = stringResource(if (expanded) R.string.chat_tool_steps_hide_hint else R.string.chat_tool_steps_show_hint)
    val stepCountText = pluralStringResource(R.plurals.chat_tool_steps_count, groupSummary.stepCount, groupSummary.stepCount)

    Column(verticalArrangement = Arrangement.spacedBy(4.dp), modifier = Modifier.fillMaxWidth()) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 44.dp)
                .clip(MaterialTheme.shapes.small)
                .clickable(role = Role.Button, onClickLabel = toggleHint) {
                    userExpanded = !expanded
                }
                .semantics(mergeDescendants = true) {
                    stateDescription = stateLabel
                }
                .padding(horizontal = 4.dp, vertical = 4.dp)
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(2.dp), modifier = Modifier.weight(1f)) {
                AidenActivityShimmerLabel(
                    label = groupSummary.summary,
                    active = active && groupSummary.isRunning,
                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                if (!expanded && groupSummary.runningLine != null) {
                    Text(
                        text = groupSummary.runningLine,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
            Text(
                text = stepCountText,
                style = MaterialTheme.typography.labelSmall,
                color = palette.secondary,
                maxLines = 1
            )
            if (groupSummary.failureCount > 0) {
                Text(
                    text = pluralStringResource(
                        R.plurals.chat_tool_steps_failed,
                        groupSummary.failureCount,
                        groupSummary.failureCount
                    ),
                    style = MaterialTheme.typography.labelSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.dangerText,
                    maxLines = 1
                )
            }
            Icon(
                imageVector = Icons.Default.ChevronRight,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier
                    .size(16.dp)
                    .graphicsLayer { rotationZ = chevronRotation }
            )
        }
        AnimatedVisibility(
            visible = expanded,
            enter = if (reduceMotion) EnterTransition.None else {
                expandVertically(AidenMotion.spatial(false), expandFrom = Alignment.Top) +
                    fadeIn(AidenMotion.nonSpatial(false))
            },
            exit = if (reduceMotion) ExitTransition.None else {
                shrinkVertically(AidenMotion.spatial(false), shrinkTowards = Alignment.Top) +
                    fadeOut(AidenMotion.nonSpatial(false))
            }
        ) {
            Surface(color = palette.raised, shape = MaterialTheme.shapes.medium, modifier = Modifier.fillMaxWidth()) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp)
                ) {
                    steps.forEach { step ->
                        key(step.id) {
                            AidenToolStepRow(
                                step = step,
                                active = active,
                                stoppedByUser = step.id in stoppedStepIds,
                                palette = palette,
                                onOpenProducedFile = onOpenProducedFile
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenToolStepRow(
    step: AidenAgentStep,
    active: Boolean,
    stoppedByUser: Boolean,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    onOpenProducedFile: ((AidenProducedFile) -> Unit)?
) {
    val lineColor = when {
        step.status == AidenAgentStepStatus.AWAITING_APPROVAL -> palette.warningText
        AidenAgentActivityPresentation.stepMark(step, stoppedByUser) == AidenAgentActivityPresentation.StepMark.ISSUE -> palette.dangerText
        else -> palette.secondary
    }
    val producedFile = step.producedFile
    val canOpenFile = producedFile != null &&
        onOpenProducedFile != null &&
        aidenProducedFileWorkspaceReference(producedFile) != null
    val openFileHint = stringResource(R.string.chat_tool_file_open_hint)
    val lineChanges = step.lineChanges?.takeIf { it.additions > 0 || it.deletions > 0 }

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .then(
                if (canOpenFile) {
                    Modifier
                        .heightIn(min = 36.dp)
                        .clip(MaterialTheme.shapes.extraSmall)
                        .clickable(role = Role.Button, onClickLabel = openFileHint) {
                            onOpenProducedFile(producedFile)
                        }
                } else Modifier
            )
    ) {
        AidenActivityShimmerLabel(
            label = AidenAgentActivityPresentation.line(step, stoppedByUser = stoppedByUser),
            active = active && step.isActive,
            style = MaterialTheme.typography.bodySmall,
            color = lineColor,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false)
        )
        if (producedFile != null) {
            val fileName = producedFile.relativePath.substringAfterLast('/')
            val fileCd = stringResource(R.string.chat_tool_file_cd, producedFile.operation, producedFile.relativePath)
            Text(
                text = stringResource(R.string.chat_timeline_file, producedFile.operation, fileName),
                style = MaterialTheme.typography.labelSmall.copy(
                    textDecoration = if (canOpenFile) TextDecoration.Underline else TextDecoration.None
                ),
                color = if (canOpenFile) palette.accentText else lineColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.semantics { contentDescription = fileCd }
            )
        }
        if (lineChanges != null) {
            Row(horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(
                    text = "+${lineChanges.additions}",
                    style = MaterialTheme.typography.labelSmall.copy(
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Medium
                    ),
                    color = palette.successText,
                    maxLines = 1
                )
                Text(
                    text = "−${lineChanges.deletions}",
                    style = MaterialTheme.typography.labelSmall.copy(
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Medium
                    ),
                    color = palette.dangerText,
                    maxLines = 1
                )
            }
        }
    }
}

@Composable
private fun AidenChronologicalReasoningCard(
    row: AidenChronologicalRow,
    active: Boolean,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette
) {
    if (row.text.isBlank()) {
        Surface(color = palette.raised, shape = MaterialTheme.shapes.medium) {
            AidenActivityShimmerLabel(
                label = row.steps.firstOrNull()?.let(AidenAgentActivityPresentation::line) ?: stringResource(R.string.chat_reasoning_thinking),
                active = active,
                style = MaterialTheme.typography.labelMedium,
                color = palette.secondary,
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp)
            )
        }
        return
    }
    // The card never opens or closes on its own: a fast model's many short thoughts
    // would otherwise move the transcript. Only the reader's tap expands it.
    var expanded by rememberSaveable(row.id) { mutableStateOf(false) }
    val reduceMotion = aidenReduceMotion()
    val chevronRotation by animateFloatAsState(
        targetValue = if (expanded) 180f else 0f,
        animationSpec = AidenMotion.spatial(reduceMotion),
        label = "reasoning_chevron"
    )
    // While thinking, the collapsed row rolls the latest finished line in place. It keeps
    // its last text after thinking ends so it can fade out; stored reasoning shows none.
    val liveLine = remember(row.text, active) { if (active) AidenReasoningLine.latest(row.text) else "" }
    var lastLine by remember(row.id) { mutableStateOf("") }
    SideEffect { if (liveLine.isNotEmpty()) lastLine = liveLine }
    val shownLine = liveLine.ifEmpty { lastLine }
    val lineAlpha by animateFloatAsState(
        targetValue = if (liveLine.isNotEmpty() && !expanded) 1f else 0f,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "reasoning_line_alpha"
    )
    val lineRise = with(LocalDensity.current) { 4.dp.roundToPx() }
    Surface(color = palette.raised, shape = MaterialTheme.shapes.medium) {
        Column(modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth().clickable(role = Role.Button) {
                    expanded = !expanded
                }
            ) {
                AidenActivityShimmerLabel(
                    label = if (active) stringResource(R.string.chat_reasoning_thinking) else row.steps.firstOrNull()?.let(AidenAgentActivityPresentation::line) ?: stringResource(R.string.chat_reasoning_thought),
                    active = active,
                    style = MaterialTheme.typography.labelMedium,
                    color = palette.secondary
                )
                // Always composed, one line tall, so the row's height never changes; only
                // its opacity does. The label stays the accessible name.
                AnimatedContent(
                    targetState = shownLine,
                    transitionSpec = {
                        // A new line rises in as the old one goes; nothing resizes.
                        val enter = if (reduceMotion) {
                            EnterTransition.None
                        } else {
                            fadeIn(AidenMotion.nonSpatial(false)) +
                                slideInVertically(AidenMotion.spatial(false)) { lineRise }
                        }
                        (enter togetherWith ExitTransition.None).using(null)
                    },
                    contentAlignment = Alignment.CenterStart,
                    label = "reasoning_line",
                    modifier = Modifier
                        .weight(1f)
                        .padding(horizontal = 10.dp)
                        .graphicsLayer { alpha = lineAlpha }
                        .clearAndSetSemantics {}
                ) { line ->
                    Text(
                        text = line,
                        style = MaterialTheme.typography.bodySmall,
                        fontWeight = FontWeight.Normal,
                        color = palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                Icon(
                    imageVector = Icons.Default.ExpandMore,
                    contentDescription = if (expanded) stringResource(R.string.chat_reasoning_collapse) else stringResource(R.string.chat_reasoning_expand),
                    tint = palette.secondary,
                    modifier = Modifier.graphicsLayer { rotationZ = chevronRotation }
                )
            }
            AnimatedVisibility(
                visible = expanded,
                enter = expandVertically(AidenMotion.spatial(reduceMotion), expandFrom = Alignment.Top) +
                    fadeIn(AidenMotion.nonSpatial(reduceMotion)),
                exit = shrinkVertically(AidenMotion.spatial(reduceMotion), shrinkTowards = Alignment.Top) +
                    fadeOut(AidenMotion.nonSpatial(reduceMotion))
            ) {
                Text(
                    text = row.text,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    modifier = Modifier.heightIn(max = 144.dp).verticalScroll(rememberScrollState()).padding(top = 6.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenActivityShimmerLabel(
    label: String,
    active: Boolean,
    style: TextStyle,
    color: Color,
    modifier: Modifier = Modifier,
    maxLines: Int = Int.MAX_VALUE,
    overflow: TextOverflow = TextOverflow.Clip
) {
    val reduceMotion = aidenReduceMotion()
    if (active && !reduceMotion) {
        val density = LocalDensity.current
        val minBandPx = remember(density) { with(density) { 36.dp.toPx() } }
        var textWidthPx by remember { mutableFloatStateOf(0f) }
        val transition = rememberInfiniteTransition(label = "ActivityLabelShimmer")
        val cycle by transition.animateFloat(
            initialValue = 0f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 1_800, easing = LinearEasing),
                repeatMode = RepeatMode.Restart
            ),
            label = "ActivityLabelShimmerCycle"
        )
        val shimmerStyle = if (textWidthPx > 0f) {
            val bandWidth = maxOf(textWidthPx * 0.55f, minBandPx)
            val startX = (textWidthPx + bandWidth) * cycle - bandWidth
            style.copy(
                brush = Brush.linearGradient(
                    colors = listOf(color, color.copy(alpha = 0.35f), color),
                    start = Offset(startX, 0f),
                    end = Offset(startX + bandWidth, 0f)
                )
            )
        } else {
            style.copy(color = color)
        }
        Text(
            text = label,
            style = shimmerStyle,
            maxLines = maxLines,
            overflow = overflow,
            modifier = modifier.onSizeChanged { textWidthPx = it.width.toFloat() }
        )
    } else {
        Text(
            text = label,
            style = style,
            color = color,
            maxLines = maxLines,
            overflow = overflow,
            modifier = modifier
        )
    }
}

@Composable
private fun AidenTimelineCollapsibleCard(
    timeline: AidenGenerationTimeline,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    isPinnedToStreamingEdge: () -> Boolean,
    loadHtml: suspend (String) -> AidenWorkspaceFileDocument? = { null },
    onOpenProducedFile: ((AidenProducedFile) -> Unit)? = null
) {
    var isExpanded by rememberSaveable { mutableStateOf(false) }
    val reduceMotion = aidenReduceMotion()
    val compactOnly = AidenAgentActivityPresentation.isCompactContextOnly(timeline.steps)
    val allowsDisclosure = !compactOnly || timeline.issueCount > 0
    val headline = if (compactOnly && !allowsDisclosure) {
        timeline.steps.lastOrNull()?.let {
            AidenAgentActivityPresentation.line(it, stoppedByUser = timeline.isStoppedByUser(it))
        }
            ?: AidenAgentActivityPresentation.summary(timeline)
    } else {
        AidenAgentActivityPresentation.summary(timeline)
    }

    Surface(
        color = palette.raised.copy(alpha = 0.7f),
        shape = MaterialTheme.shapes.medium,
        modifier = Modifier
            .fillMaxWidth()
            .then(
                // A height animation under the pinned live edge would drag the
                // streaming transcript with it, so the card resizes at once then.
                // Reduced motion resizes at once too.
                if (isPinnedToStreamingEdge() || reduceMotion) Modifier
                else Modifier.animateContentSize(AidenMotion.spatialExpressiveSpring<IntSize>())
            )
    ) {
        Column(modifier = Modifier.padding(10.dp)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .then(
                        if (allowsDisclosure) Modifier.clickable { isExpanded = !isExpanded }
                        else Modifier
                    )
            ) {
                // A run the person stopped, with nothing else wrong, gets a neutral
                // stop mark: they asked for it, so it is neither a warning nor a success.
                val stoppedRun = timeline.issueCount == 0 && timeline.userStoppedStepIds.isNotEmpty()
                Icon(
                    imageVector = when {
                        timeline.issueCount > 0 -> Icons.Default.Warning
                        stoppedRun -> Icons.Default.StopCircle
                        else -> Icons.Default.CheckCircle
                    },
                    contentDescription = null,
                    tint = when {
                        timeline.issueCount > 0 -> palette.warning
                        stoppedRun -> palette.secondary
                        else -> palette.success
                    },
                    modifier = Modifier.size(16.dp)
                )
                Spacer(modifier = Modifier.width(8.dp))
                Text(
                    text = headline,
                    style = MaterialTheme.typography.labelMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    modifier = Modifier.weight(1f)
                )
                if (allowsDisclosure) {
                    Icon(
                        imageVector = if (isExpanded) Icons.Default.ExpandLess else Icons.Default.ExpandMore,
                        contentDescription = if (isExpanded) stringResource(R.string.action_collapse) else stringResource(R.string.action_expand),
                        tint = palette.secondary,
                        modifier = Modifier.size(18.dp)
                    )
                }
            }

            if (allowsDisclosure && isExpanded) {
                Spacer(modifier = Modifier.height(8.dp))
                HorizontalDivider(color = palette.secondary.copy(alpha = 0.12f))
                Spacer(modifier = Modifier.height(6.dp))

                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    for (step in timeline.steps) {
                        val stoppedByUser = timeline.isStoppedByUser(step)
                        val mark = AidenAgentActivityPresentation.stepMark(step, stoppedByUser)
                        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                            Icon(
                                imageVector = when (mark) {
                                    AidenAgentActivityPresentation.StepMark.ISSUE -> Icons.Default.ErrorOutline
                                    AidenAgentActivityPresentation.StepMark.STOPPED -> Icons.Default.StopCircle
                                    AidenAgentActivityPresentation.StepMark.DONE -> Icons.Default.Check
                                },
                                contentDescription = null,
                                tint = when (mark) {
                                    AidenAgentActivityPresentation.StepMark.ISSUE -> palette.danger
                                    AidenAgentActivityPresentation.StepMark.STOPPED -> palette.secondary
                                    AidenAgentActivityPresentation.StepMark.DONE -> palette.success
                                },
                                modifier = Modifier.size(12.dp)
                            )
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(
                                text = AidenAgentActivityPresentation.line(step, stoppedByUser),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.foreground,
                                modifier = Modifier.weight(1f)
                            )
                            step.producedFile?.let { file ->
                                if (AidenHtmlFileLink.fromProducedFile(file, step.toolName) != null) {
                                    AidenHtmlFileWrittenRow(
                                        file = file,
                                        toolName = step.toolName,
                                        loadHtml = loadHtml,
                                        modifier = Modifier.widthIn(max = 180.dp)
                                    )
                                } else {
                                    val canOpen = onOpenProducedFile != null &&
                                        aidenProducedFileWorkspaceReference(file) != null
                                    val openHint = stringResource(R.string.chat_tool_file_open_hint)
                                    Text(
                                        text = stringResource(R.string.chat_timeline_file, file.operation, file.relativePath.substringAfterLast('/')),
                                        style = MaterialTheme.typography.labelSmall.copy(
                                            textDecoration = if (canOpen) TextDecoration.Underline else TextDecoration.None
                                        ),
                                        color = if (canOpen) palette.accentText else palette.foreground,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        modifier = if (canOpen) {
                                            Modifier.clickable(role = Role.Button, onClickLabel = openHint) {
                                                onOpenProducedFile(file)
                                            }
                                        } else Modifier
                                    )
                                }
                            }
                            step.lineChanges?.let { lines ->
                                Surface(
                                    color = palette.canvas,
                                    shape = MaterialTheme.shapes.extraSmall,
                                    modifier = Modifier.padding(start = 4.dp)
                                ) {
                                    Row(modifier = Modifier.padding(horizontal = 4.dp, vertical = 2.dp)) {
                                        Text(
                                            "+${lines.additions}",
                                            style = MaterialTheme.typography.labelSmall.copy(
                                                fontFamily = FontFamily.Monospace,
                                                fontWeight = FontWeight.Medium
                                            ),
                                            color = palette.successText
                                        )
                                        Spacer(modifier = Modifier.width(3.dp))
                                        Text(
                                            "−${lines.deletions}",
                                            style = MaterialTheme.typography.labelSmall.copy(
                                                fontFamily = FontFamily.Monospace,
                                                fontWeight = FontWeight.Medium
                                            ),
                                            color = palette.dangerText
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/** The transcript item that holds the live card; the final message replaces it. */
internal const val LIVE_STREAM_ITEM_KEY = "live_stream"

/** The reply body's text style, shared by finished messages and the live card. */
@Composable
internal fun aidenMessageBodyStyle(palette: sbtbiswas.AidenOnTheGo.config.AidenPalette): TextStyle =
    MaterialTheme.typography.bodyLarge.copy(color = palette.foreground)

internal val CODE_BLOCK_REGEX = Regex("```([a-zA-Z0-9_-]*)\\n?([\\s\\S]*?)```")

@Composable
internal fun RichFormattedMessage(
    text: String,
    palette: sbtbiswas.AidenOnTheGo.config.AidenPalette,
    onCopy: (String) -> Unit,
    onOpenUrl: (String) -> Unit,
    modifier: Modifier = Modifier,
    selectable: Boolean = false
) {
    AidenMarkdownView(
        content = text,
        palette = palette,
        onOpenUrl = onOpenUrl,
        onCopy = onCopy,
        modifier = modifier,
        selectable = selectable
    )
}

private fun copyToClipboard(context: android.content.Context, text: String) {
    val clipboard = context.getSystemService(android.content.Context.CLIPBOARD_SERVICE) as? android.content.ClipboardManager
    val clip = android.content.ClipData.newPlainText("Aiden", text)
    clipboard?.setPrimaryClip(clip)
}

private fun shareText(context: android.content.Context, text: String) {
    val sendIntent = Intent().apply {
        action = Intent.ACTION_SEND
        putExtra(Intent.EXTRA_TEXT, text)
        type = "text/plain"
    }
    val shareIntent = Intent.createChooser(sendIntent, null)
    context.startActivity(shareIntent)
}

private fun getFileName(context: android.content.Context, uri: Uri): String? {
    var name: String? = null
    if (uri.scheme == "content") {
        runCatching {
            context.contentResolver.query(uri, null, null, null, null)?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (index >= 0) {
                        name = cursor.getString(index)
                    }
                }
            }
        }
    }
    if (name == null) {
        name = uri.path?.let { File(it).name }
    }
    return name
}

private fun isImageExtension(name: String): Boolean {
    val ext = File(name).extension.lowercase()
    return ext in setOf("png", "jpg", "jpeg", "heic", "heif", "webp")
}

private suspend fun readContentUriBounded(
    context: android.content.Context,
    uri: Uri,
    maximumBytes: Int
): ByteArray? = withContext(Dispatchers.IO) {
    context.contentResolver.openInputStream(uri)?.use { input ->
        val output = java.io.ByteArrayOutputStream(minOf(maximumBytes, 64 * 1024))
        val buffer = ByteArray(16 * 1024)
        var total = 0
        while (true) {
            coroutineContext.ensureActive()
            val read = input.read(buffer)
            if (read < 0) break
            total += read
            if (total > maximumBytes) return@withContext null
            output.write(buffer, 0, read)
        }
        output.toByteArray()
    }
}

/**
 * The error above the composer. [onContinueInNewChat] adds the revision 64 Continue action, for a
 * refusal whose host offered to continue the chat in another workspace.
 */
@Composable
internal fun AidenChatErrorBanner(
    message: String,
    onContinueInNewChat: (() -> Unit)? = null,
    continueEnabled: Boolean = true
) {
    val palette = AidenTheme.palette
    Card(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 4.dp),
        colors = CardDefaults.cardColors(containerColor = palette.danger.copy(alpha = 0.12f)),
        shape = MaterialTheme.shapes.medium
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.padding(10.dp)
        ) {
            Icon(Icons.Default.ErrorOutline, contentDescription = null, tint = palette.dangerText, modifier = Modifier.size(16.dp))
            Spacer(modifier = Modifier.width(8.dp))
            Text(text = message, style = MaterialTheme.typography.bodySmall, color = palette.dangerText)
        }
        if (onContinueInNewChat != null) {
            // Lines up with the message, past the icon and its gap.
            AidenContinueInNewChatAction(
                enabled = continueEnabled,
                onClick = onContinueInNewChat,
                modifier = Modifier.padding(start = 34.dp, end = 10.dp, bottom = 10.dp)
            )
        }
    }
}
