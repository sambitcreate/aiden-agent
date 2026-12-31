package sbtbiswas.AidenOnTheGo.features.scheduled

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.core.content.ContextCompat
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.*
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.platform.LocalContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.notifications.AidenScheduledRunNotifier
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import androidx.compose.foundation.lazy.itemsIndexed
import sbtbiswas.AidenOnTheGo.ui.theme.AidenActivityDot
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenGroupCard
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSectionLabel
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSegmentedPillRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.time.Instant
import java.util.UUID
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.platform.LocalResources
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.ui.theme.AidenButtonDefaults
import sbtbiswas.AidenOnTheGo.ui.theme.aidenSwitchColors

/** One paired computer offered in the Scheduled Tasks machine picker. */
data class AidenScheduledMachineOption(
    val id: String,
    val name: String,
    val isOffline: Boolean = false
)

/** Starter prompts for the "Ask Aiden" scheduled-task chat flow, matching iOS. */
data class AidenScheduledTaskSuggestion(
    val id: String,
    val title: String,
    val cadenceLabel: String,
    val subtitle: String,
    val prefillPrompt: String,
    @param:StringRes val titleRes: Int,
    @param:StringRes val cadenceLabelRes: Int,
    @param:StringRes val subtitleRes: Int,
    @param:StringRes val prefillPromptRes: Int
) {
    companion object {
        const val DEFAULT_ASK_AIDEN_PROMPT = "Let\u2019s start a scheduled task"
        @StringRes
        val DEFAULT_ASK_AIDEN_PROMPT_RES: Int = R.string.scheduled_ask_default_prompt

        val ALL: List<AidenScheduledTaskSuggestion> = listOf(
            AidenScheduledTaskSuggestion(
                id = "daily-brief",
                title = "Daily brief",
                cadenceLabel = "Weekdays, 8:00 AM",
                subtitle = "Summarize open work and important updates each weekday morning.",
                prefillPrompt = "Let\u2019s start a scheduled task named \"Daily brief\". Summarize the important changes and open work each weekday at 8:00 AM.",
                titleRes = R.string.scheduled_suggestion_daily_brief_title,
                cadenceLabelRes = R.string.scheduled_suggestion_daily_brief_cadence,
                subtitleRes = R.string.scheduled_suggestion_daily_brief_subtitle,
                prefillPromptRes = R.string.scheduled_suggestion_daily_brief_prompt
            ),
            AidenScheduledTaskSuggestion(
                id = "weekly-review",
                title = "Weekly review",
                cadenceLabel = "Fridays, 4:00 PM",
                subtitle = "Review progress, risks, and next actions every Friday afternoon.",
                prefillPrompt = "Let\u2019s start a scheduled task named \"Weekly review\". Review this week\u2019s work, unresolved risks, and the best next actions every Friday at 4:00 PM.",
                titleRes = R.string.scheduled_suggestion_weekly_review_title,
                cadenceLabelRes = R.string.scheduled_suggestion_weekly_review_cadence,
                subtitleRes = R.string.scheduled_suggestion_weekly_review_subtitle,
                prefillPromptRes = R.string.scheduled_suggestion_weekly_review_prompt
            ),
            AidenScheduledTaskSuggestion(
                id = "follow-up-monitor",
                title = "Follow-up monitor",
                cadenceLabel = "Weekdays, 9:00 AM",
                subtitle = "Check for noteworthy updates every weekday and alert when action is needed.",
                prefillPrompt = "Let\u2019s start a scheduled task named \"Follow-up monitor\". Check for noteworthy updates every weekday at 9:00 AM and alert me only when action is needed.",
                titleRes = R.string.scheduled_suggestion_follow_up_title,
                cadenceLabelRes = R.string.scheduled_suggestion_follow_up_cadence,
                subtitleRes = R.string.scheduled_suggestion_follow_up_subtitle,
                prefillPromptRes = R.string.scheduled_suggestion_follow_up_prompt
            )
        )
    }
}

/** Trailing control state of a scheduled task row, matching iOS `AidenScheduledTaskRow.Status`. */
sealed interface AidenScheduledRowTrailing {
    data object Running : AidenScheduledRowTrailing
    data class Toggle(val enabled: Boolean, val lastRunFailed: Boolean) : AidenScheduledRowTrailing
}

/**
 * Resolves the trailing state for [task]. Running replaces the switch; otherwise the switch
 * remains interactive and displays a red "Failed" label beside it when `lastResult == ERROR`.
 */
fun aidenScheduledRowTrailing(task: AidenScheduledTask): AidenScheduledRowTrailing =
    if (task.running) {
        AidenScheduledRowTrailing.Running
    } else {
        AidenScheduledRowTrailing.Toggle(
            enabled = task.enabled,
            lastRunFailed = task.lastResult == AidenScheduledTaskResult.ERROR
        )
    }

/** Formats the accepted-run banner using the 12-character run ID prefix, matching iOS. */
fun aidenScheduledRunAcceptedBanner(runId: String, format: String): String =
    String.format(format, runId.take(12))

private enum class AidenScheduledScreenPage {
    NO_ACCESS,
    LIST,
    DETAIL,
    EDITOR
}

/**
 * Live scheduled-task write transport for [AidenScheduledTasksScreen]. Every
 * call verifies [AidenRemoteCoordinator.holdsReadAuthority] before sending and
 * before accepting the reply, so a response from a host that was unpaired or
 * switched while the write was out never lands on the current host.
 */
internal class AidenRemoteScheduledTaskMutationTransport(
    private val coordinator: AidenRemoteCoordinator,
    private val client: AidenRemoteClient,
    private val instanceId: String
) : AidenScheduledTaskMutationTransport {
    private fun requireAuthority() {
        if (!coordinator.holdsReadAuthority(client, instanceId)) {
            throw AidenRemoteClientException.InstallationChanged
        }
    }

    override suspend fun createTask(
        mutation: AidenScheduledTaskMutation,
        idempotencyKey: String
    ): AidenScheduledTask {
        requireAuthority()
        val saved = client.createScheduledTask(mutation, idempotencyUuid(idempotencyKey))
        requireAuthority()
        return saved
    }

    @Suppress("UNUSED_PARAMETER")
    override suspend fun updateTask(
        id: String,
        revision: String,
        mutation: AidenScheduledTaskMutation,
        idempotencyKey: String
    ): AidenScheduledTask {
        requireAuthority()
        val saved = client.updateScheduledTask(id, revision, mutation)
        requireAuthority()
        return saved
    }

    override suspend fun previewSchedule(cron: String, timezone: String, count: Int): List<Instant>? {
        requireAuthority()
        val dates = client.previewSchedule(cron, timezone, count)
        requireAuthority()
        return dates
    }

    override suspend fun loadScripts(workspaceId: String?): List<AidenScheduledScript>? {
        requireAuthority()
        val scripts = client.scheduledScripts(workspaceId)
        requireAuthority()
        return scripts
    }

    override suspend fun loadMcpServers(): List<AidenScheduledMcpServer>? {
        requireAuthority()
        val servers = client.scheduledMcpServers()
        requireAuthority()
        return servers
    }

    private fun idempotencyUuid(raw: String): UUID = try {
        UUID.fromString(raw)
    } catch (_: IllegalArgumentException) {
        UUID.nameUUIDFromBytes(raw.toByteArray(Charsets.UTF_8))
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenScheduledTasksScreen(
    coordinator: AidenRemoteCoordinator,
    pendingRunKeys: AidenScheduledRunIdempotencyKeys,
    onNavigateBack: () -> Unit,
    mutationTransport: AidenScheduledTaskMutationTransport? = null,
    onAskAiden: ((String?) -> Unit)? = null,
    machines: List<AidenScheduledMachineOption> = emptyList(),
    selectedMachineId: String? = null,
    onSelectMachine: ((String) -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val showsUp = LocalAidenShowsUpNavigation.current
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val notifier = remember { AidenScheduledRunNotifier(context.applicationContext) }
    val client by coordinator.client.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeInstallationId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val activeInstallation = installations.firstOrNull { it.id == activeInstallationId }
    val instanceId = activeInstallation?.instanceId
    val canReadSchedules = activeInstallation?.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_READ) == true
    val canWriteSchedules = activeInstallation?.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_WRITE) == true
    val resources = LocalResources.current

    var tasks by remember(instanceId, canReadSchedules) {
        mutableStateOf(
            if (canReadSchedules && instanceId != null) {
                coordinator.scheduledCache.loadForScheduleReadAccess(instanceId, canRead = true)?.tasks.orEmpty()
            } else {
                emptyList()
            }
        )
    }
    var scheduledSettings by remember(instanceId, canReadSchedules) {
        mutableStateOf(
            if (canReadSchedules && instanceId != null) {
                coordinator.scheduledCache.loadForScheduleReadAccess(instanceId, canRead = true)?.settings
            } else {
                null
            }
        )
    }
    var settingsSaving by remember { mutableStateOf(false) }
    var isLoading by remember { mutableStateOf(tasks.isEmpty() && client != null) }
    var isPullRefreshing by remember { mutableStateOf(false) }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    var acceptedRunBanner by remember { mutableStateOf<String?>(null) }
    var operationTaskId by remember { mutableStateOf<String?>(null) }
    var operationRequestId by remember { mutableStateOf<UUID?>(null) }
    // A pending label for writes that wait for the desktop (Run now, Delete).
    var operationLabel by remember { mutableStateOf<String?>(null) }
    var selectedTaskId by rememberSaveable { mutableStateOf<String?>(null) }
    var creatingTask by rememberSaveable { mutableStateOf(false) }
    var editingTaskId by rememberSaveable { mutableStateOf<String?>(null) }
    var createMenuOpen by remember { mutableStateOf(false) }
    var showRunNowConfirmation by remember { mutableStateOf(false) }
    var editorWorkspaces by remember { mutableStateOf<List<AidenWorkspace>>(emptyList()) }
    var editorMcpServers by remember { mutableStateOf<List<AidenScheduledMcpServer>>(emptyList()) }
    var editorHasMcpInventory by remember { mutableStateOf(false) }
    var editorModelCatalog by remember { mutableStateOf<AidenModelCatalog?>(null) }
    val coordinatorWorkspaces by coordinator.workspaces.collectAsStateWithLifecycle()
    val effectiveTransport = remember(mutationTransport, coordinator, client, instanceId) {
        if (mutationTransport != null) {
            mutationTransport
        } else {
            val activeClient = client
            val targetInstance = instanceId
            if (activeClient != null && targetInstance != null) {
                AidenRemoteScheduledTaskMutationTransport(coordinator, activeClient, targetInstance)
            } else {
                null
            }
        }
    }
    val editorOpen = creatingTask || editingTaskId != null
    fun closeEditor() {
        if (operationTaskId == null) {
            creatingTask = false
            editingTaskId = null
        }
    }
    BackHandler(enabled = editorOpen) { closeEditor() }
    BackHandler(enabled = !editorOpen && selectedTaskId != null) { selectedTaskId = null }
    var query by rememberSaveable { mutableStateOf("") }
    var filter by rememberSaveable { mutableStateOf(AidenScheduledTaskFilter.ALL) }
    var runs by remember { mutableStateOf<List<AidenScheduledRun>>(emptyList()) }
    var runsLoading by remember { mutableStateOf(false) }
    var showDeleteConfirmation by remember { mutableStateOf(false) }
    var requestedNotificationPermission by rememberSaveable { mutableStateOf(false) }
    val notificationPermissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
        // Persist only once the system dialog resolves — a process death while
        // it is up must not permanently suppress the prompt.
        onResult = { requestedNotificationPermission = true }
    )

    // Scheduled-run notifications need POST_NOTIFICATIONS on API 33+; prompt
    // here rather than relying on the chat-streaming path to have asked first.
    LaunchedEffect(canReadSchedules) {
        if (
            canReadSchedules &&
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !requestedNotificationPermission &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    fun hasCurrentAccess(capability: AidenRemoteCapability): Boolean {
        val current = coordinator.installationStore.activeInstallation ?: return false
        return current.instanceId == instanceId && current.hasNegotiatedAccess(capability)
    }

    fun isCurrentRequest(activeClient: AidenRemoteClient, capability: AidenRemoteCapability): Boolean =
        coordinator.client.value === activeClient && hasCurrentAccess(capability)

    fun canEditTask(task: AidenScheduledTask): Boolean =
        client != null &&
            connectionState == AidenConnectionState.CONNECTED &&
            canWriteSchedules &&
            hasCurrentAccess(AidenRemoteCapability.SCHEDULE_WRITE) &&
            task.canBeginEdit(editorHasMcpInventory)

    fun retainSnapshot(next: List<AidenScheduledTask>, nextSettings: AidenScheduledSettings? = scheduledSettings) {
        tasks = next
        scheduledSettings = nextSettings
        instanceId?.let { coordinator.scheduledCache.store(it, next, settings = nextSettings) }
        if (selectedTaskId != null && next.none { it.id == selectedTaskId }) selectedTaskId = null
    }

    suspend fun refresh(showSpinner: Boolean = false) {
        val activeClient = client
        if (activeClient == null || !hasCurrentAccess(AidenRemoteCapability.SCHEDULE_READ)) {
            isLoading = false
            return
        }
        if (showSpinner) isLoading = true
        errorMessage = null
        try {
            val accepted = activeClient.scheduledTasks()
            val loadedSettings = try {
                activeClient.scheduledSettings()
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                scheduledSettings
            }
            if (isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_READ)) {
                retainSnapshot(accepted, loadedSettings)
            }
            instanceId?.let { notifier.deliver(it, activeClient) }
        } catch (error: Exception) {
            if (error !is CancellationException && isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_READ)) {
                errorMessage = error.message ?: resources.getString(R.string.scheduled_load_failed)
            }
        } finally {
            if (isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_READ)) isLoading = false
        }
    }

    /**
     * Sends one task write. [optimistic] shows its expected result at once; the desktop's
     * answer replaces it, and a failure restores the task as it was before the refresh.
     */
    fun mutate(
        taskId: String,
        optimistic: ((AidenScheduledTask) -> AidenScheduledTask)? = null,
        action: suspend () -> AidenScheduledTask
    ) {
        val activeClient = client ?: return
        if (operationTaskId != null || !hasCurrentAccess(AidenRemoteCapability.SCHEDULE_WRITE)) return
        val requestId = UUID.randomUUID()
        val previous = tasks.firstOrNull { it.id == taskId }
        operationTaskId = taskId
        operationRequestId = requestId
        errorMessage = null
        if (optimistic != null && previous != null) {
            tasks = aidenScheduledTasksReplacing(tasks, optimistic(previous))
        }
        scope.launch {
            try {
                val updated = action()
                if (isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_WRITE)) {
                    retainSnapshot(aidenScheduledTasksReplacing(tasks, updated))
                }
            } catch (error: Exception) {
                if (optimistic != null && previous != null) tasks = aidenScheduledTasksReplacing(tasks, previous)
                if (error !is CancellationException && isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_WRITE)) {
                    errorMessage = error.message ?: resources.getString(R.string.scheduled_update_failed)
                    refresh()
                }
            } finally {
                if (aidenScheduledOperationCanClear(operationRequestId, requestId)) {
                    operationTaskId = null
                    operationRequestId = null
                    operationLabel = null
                }
            }
        }
    }

    fun loadRuns(taskId: String) {
        runs = if (canReadSchedules) {
            instanceId?.let {
                coordinator.scheduledCache.loadForScheduleReadAccess(it, canRead = true)?.runs?.get(taskId)
            }.orEmpty()
        } else {
            emptyList()
        }
        val activeClient = client
        if (activeClient == null || !hasCurrentAccess(AidenRemoteCapability.SCHEDULE_READ)) {
            runsLoading = false
            return
        }
        runsLoading = true
        scope.launch {
            try {
                val accepted = activeClient.scheduledRuns(taskId)
                if (isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_READ) && selectedTaskId == taskId) {
                    runs = accepted
                    instanceId?.let { coordinator.scheduledCache.store(accepted, taskId, it) }
                }
            } catch (_: Exception) {
                // A retained run snapshot is preferable to replacing detail content with a transient error.
            } finally {
                if (isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_READ) && selectedTaskId == taskId) runsLoading = false
            }
        }
    }

    fun toggle(task: AidenScheduledTask) {
        val activeClient = client ?: return
        if (!hasCurrentAccess(AidenRemoteCapability.SCHEDULE_WRITE)) return
        val revision = task.revision
        // Pause and Resume flip at once; the switch is the pending state.
        val flipped: (AidenScheduledTask) -> AidenScheduledTask = { it.copy(enabled = !task.enabled) }
        if (task.enabled) {
            mutate(task.id, flipped) { activeClient.pauseScheduledTask(task.id, revision) }
        } else {
            mutate(task.id, flipped) { activeClient.resumeScheduledTask(task.id, revision) }
        }
    }

    LaunchedEffect(client, connectionState, instanceId, canReadSchedules) {
        if (!canReadSchedules) {
            instanceId?.let { coordinator.scheduledCache.loadForScheduleReadAccess(it, canRead = false) }
            tasks = emptyList()
            selectedTaskId = null
            runs = emptyList()
            operationTaskId = null
            operationRequestId = null
            isLoading = false
            return@LaunchedEffect
        }
        val cached = instanceId?.let {
            coordinator.scheduledCache.loadForScheduleReadAccess(it, canRead = true)?.tasks
        }.orEmpty()
        if (cached.isNotEmpty()) tasks = cached
        if (client != null && connectionState == AidenConnectionState.CONNECTED) refresh(showSpinner = tasks.isEmpty())
        else isLoading = false
    }

    LaunchedEffect(instanceId) {
        selectedTaskId = null
        creatingTask = false
        editingTaskId = null
        query = ""
        filter = AidenScheduledTaskFilter.ALL
        errorMessage = null
        acceptedRunBanner = null
        showRunNowConfirmation = false
        operationTaskId = null
        operationRequestId = null
        runs = emptyList()
        editorWorkspaces = emptyList()
        editorMcpServers = emptyList()
        editorHasMcpInventory = false
        editorModelCatalog = null
    }

    LaunchedEffect(canWriteSchedules, effectiveTransport) {
        if (!canWriteSchedules) return@LaunchedEffect
        val loaded = try {
            effectiveTransport?.loadMcpServers()
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            null
        }
        if (loaded != null) {
            editorMcpServers = loaded
            editorHasMcpInventory = true
        }
    }

    LaunchedEffect(editorOpen, coordinatorWorkspaces, client, instanceId) {
        if (!editorOpen) return@LaunchedEffect
        if (coordinatorWorkspaces.isNotEmpty()) {
            editorWorkspaces = coordinatorWorkspaces
            return@LaunchedEffect
        }
        val activeClient = client
        if (activeClient == null || !coordinator.holdsReadAuthority(activeClient, instanceId)) {
            editorWorkspaces = emptyList()
            return@LaunchedEffect
        }
        val loaded = try {
            activeClient.workspaces()
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            emptyList()
        }
        if (coordinator.holdsReadAuthority(activeClient, instanceId)) {
            editorWorkspaces = loaded
        }
    }

    LaunchedEffect(editorOpen, client, instanceId, canWriteSchedules) {
        if (!editorOpen || !canWriteSchedules) return@LaunchedEffect
        val activeClient = client ?: return@LaunchedEffect
        if (!coordinator.holdsReadAuthority(activeClient, instanceId)) {
            editorModelCatalog = null
            return@LaunchedEffect
        }
        val catalog = try {
            activeClient.modelCatalog()
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            null
        }
        if (coordinator.holdsReadAuthority(activeClient, instanceId)) {
            editorModelCatalog = catalog
        }
    }

    LaunchedEffect(editingTaskId, tasks) {
        if (editingTaskId != null && tasks.none { it.id == editingTaskId }) editingTaskId = null
    }

    LaunchedEffect(selectedTaskId, client) {
        acceptedRunBanner = null
        showRunNowConfirmation = false
        selectedTaskId?.let(::loadRuns) ?: run { runs = emptyList() }
    }

    val selectedTask = tasks.firstOrNull { it.id == selectedTaskId }
    val visibleTasks = remember(tasks, query, filter) {
        AidenScheduledTaskPresentation.visible(tasks, query, filter)
    }
    val editingTask = editingTaskId?.let { id -> tasks.firstOrNull { it.id == id } }
    val editorTask = if (creatingTask) null else editingTask
    val editorTaskIdempotencyKeys = remember(instanceId, editorTask?.id) { mutableMapOf<String, String>() }
    val canCreateManual = operationTaskId == null && canWriteSchedules && hasCurrentAccess(AidenRemoteCapability.SCHEDULE_WRITE)

    val currentPage = when {
        creatingTask || editorTask != null -> AidenScheduledScreenPage.EDITOR
        !canReadSchedules -> AidenScheduledScreenPage.NO_ACCESS
        selectedTask != null -> AidenScheduledScreenPage.DETAIL
        else -> AidenScheduledScreenPage.LIST
    }

    fun executeRunNow(target: AidenScheduledTask) {
        val activeClient = client ?: return
        if (operationTaskId != null || !hasCurrentAccess(AidenRemoteCapability.SCHEDULE_WRITE)) return
        val requestId = UUID.randomUUID()
        operationTaskId = target.id
        operationRequestId = requestId
        operationLabel = resources.getString(R.string.scheduled_starting)
        errorMessage = null
        val runKey = pendingRunKeys.keyFor(target.id)
        scope.launch {
            try {
                val accepted = activeClient.runScheduledTask(target.id, target.revision, runKey)
                pendingRunKeys.accepted(target.id)
                if (!isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_WRITE)) return@launch
                acceptedRunBanner = aidenScheduledRunAcceptedBanner(
                    accepted.runId,
                    resources.getString(R.string.scheduled_run_accepted_banner)
                )
                refresh()
                loadRuns(target.id)
            } catch (_: CancellationException) {
                // Cancellation does not prove whether the paired desktop accepted the run.
            } catch (error: Exception) {
                pendingRunKeys.failed(target.id, error)
                if (isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_WRITE)) {
                    errorMessage = error.message ?: resources.getString(R.string.scheduled_start_failed)
                }
            } finally {
                if (aidenScheduledOperationCanClear(operationRequestId, requestId)) {
                    operationTaskId = null
                    operationRequestId = null
                    operationLabel = null
                }
            }
        }
    }

    AnimatedContent(
        targetState = currentPage,
        transitionSpec = {
            fadeIn(AidenMotion.nonSpatial(reduceMotion)) togetherWith
                fadeOut(AidenMotion.nonSpatial(reduceMotion))
        },
        label = "scheduled_screen_page",
        modifier = Modifier.fillMaxSize()
    ) { page ->
        if (page == AidenScheduledScreenPage.EDITOR) {
            val editorDefaultTimezone = scheduledSettings
                ?.defaultTimezone
                ?.trim()
                .orEmpty()
                .ifEmpty { java.time.ZoneId.systemDefault().id }
            Surface(
                modifier = Modifier.fillMaxSize(),
                color = palette.canvas
            ) {
                AidenScheduledTaskEditorScreen(
                    task = editorTask,
                    transport = effectiveTransport,
                    onDismiss = ::closeEditor,
                    onSaved = { saved ->
                        retainSnapshot(aidenScheduledTasksUpserting(tasks, saved))
                        creatingTask = false
                        editingTaskId = null
                        errorMessage = null
                        scope.launch { refresh() }
                    },
                    workspaceChoices = editorWorkspaces,
                    mcpServers = editorMcpServers,
                    hasCurrentMcpInventory = editorHasMcpInventory,
                    canWrite = canWriteSchedules && hasCurrentAccess(AidenRemoteCapability.SCHEDULE_WRITE),
                    defaultTimezone = editorDefaultTimezone,
                    modelCatalog = editorModelCatalog,
                    idempotencyKeys = editorTaskIdempotencyKeys
                )
            }
        } else {
            Scaffold(
                topBar = {
                    TopAppBar(
                        title = {
                            Text(
                                if (page == AidenScheduledScreenPage.DETAIL) {
                                    selectedTask?.name ?: stringResource(R.string.scheduled_title)
                                } else {
                                    stringResource(R.string.scheduled_title)
                                },
                                style = MaterialTheme.typography.titleLarge,
                                fontWeight = FontWeight.Medium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                        },
                        navigationIcon = {
                            if (showsUp || page == AidenScheduledScreenPage.DETAIL) {
                                IconButton(onClick = {
                                    if (page == AidenScheduledScreenPage.DETAIL) selectedTaskId = null else onNavigateBack()
                                }) {
                                    Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.action_back), tint = palette.foreground)
                                }
                            }
                        },
                        actions = {
                            if (page == AidenScheduledScreenPage.LIST && (canWriteSchedules || onAskAiden != null)) {
                                if (onAskAiden != null) {
                                    Box {
                                        IconButton(
                                            onClick = { createMenuOpen = true },
                                            enabled = operationTaskId == null
                                        ) {
                                            Icon(
                                                Icons.Default.Add,
                                                contentDescription = stringResource(R.string.scheduled_editor_create_cd),
                                                tint = palette.foreground
                                            )
                                        }
                                        DropdownMenu(
                                            expanded = createMenuOpen,
                                            onDismissRequest = { createMenuOpen = false },
                                            containerColor = palette.raised
                                        ) {
                                            DropdownMenuItem(
                                                text = { Text(stringResource(R.string.scheduled_create_ask_aiden)) },
                                                leadingIcon = { Icon(Icons.Outlined.AutoAwesome, contentDescription = null) },
                                                onClick = {
                                                    createMenuOpen = false
                                                    onAskAiden(resources.getString(AidenScheduledTaskSuggestion.DEFAULT_ASK_AIDEN_PROMPT_RES))
                                                },
                                                modifier = Modifier.heightIn(min = 48.dp)
                                            )
                                            DropdownMenuItem(
                                                text = { Text(stringResource(R.string.scheduled_create_manual)) },
                                                leadingIcon = { Icon(Icons.Outlined.Tune, contentDescription = null) },
                                                enabled = canCreateManual,
                                                onClick = {
                                                    createMenuOpen = false
                                                    if (canCreateManual) {
                                                        creatingTask = true
                                                        editingTaskId = null
                                                    }
                                                },
                                                modifier = Modifier.heightIn(min = 48.dp)
                                            )
                                        }
                                    }
                                } else if (canWriteSchedules) {
                                    IconButton(
                                        onClick = {
                                            if (canCreateManual) {
                                                creatingTask = true
                                                editingTaskId = null
                                            }
                                        },
                                        enabled = canCreateManual
                                    ) {
                                        Icon(Icons.Default.Add, contentDescription = stringResource(R.string.scheduled_editor_create_cd), tint = palette.foreground)
                                    }
                                }
                            }
                            if (page == AidenScheduledScreenPage.LIST && client != null && canReadSchedules) {
                                IconButton(
                                    onClick = { scope.launch { refresh(showSpinner = tasks.isEmpty()) } },
                                    enabled = !isLoading
                                ) {
                                    Icon(Icons.Outlined.Refresh, contentDescription = stringResource(R.string.scheduled_refresh_cd), tint = palette.foreground)
                                }
                            }
                        },
                        colors = TopAppBarDefaults.topAppBarColors(
                            containerColor = palette.canvas,
                            titleContentColor = palette.foreground
                        )
                    )
                },
                containerColor = palette.canvas
            ) { padding ->
                when (page) {
                    AidenScheduledScreenPage.NO_ACCESS -> AidenEmptyState(
                        icon = Icons.Outlined.Lock,
                        title = stringResource(R.string.scheduled_access_unavailable_title),
                        body = stringResource(R.string.scheduled_access_unavailable_body),
                        modifier = Modifier.fillMaxSize().padding(padding)
                    )
                    AidenScheduledScreenPage.DETAIL -> {
                        val detailTask = selectedTask
                        if (detailTask != null) {
                            PullToRefreshBox(
                                isRefreshing = isPullRefreshing,
                                onRefresh = {
                                    scope.launch {
                                        isPullRefreshing = true
                                        try {
                                            refresh(showSpinner = false)
                                            loadRuns(detailTask.id)
                                        } finally {
                                            isPullRefreshing = false
                                        }
                                    }
                                },
                                modifier = Modifier.fillMaxSize().padding(padding)
                            ) {
                                AidenScheduledTaskDetail(
                                    task = detailTask,
                                    runs = runs,
                                    runsLoading = runsLoading,
                                    isConnected = client != null && connectionState == AidenConnectionState.CONNECTED,
                                    canManage = client != null && connectionState == AidenConnectionState.CONNECTED && canWriteSchedules,
                                    operationInProgress = operationTaskId == detailTask.id,
                                    pendingLabel = operationLabel.takeIf { operationTaskId == detailTask.id },
                                    errorMessage = errorMessage,
                                    acceptedRunMessage = acceptedRunBanner,
                                    onDismissAcceptedRun = { acceptedRunBanner = null },
                                    onToggleEnabled = { toggle(detailTask) },
                                    onRunNow = { showRunNowConfirmation = true },
                                    onDelete = { showDeleteConfirmation = true },
                                    canEdit = canEditTask(detailTask),
                                    onEdit = {
                                        if (canEditTask(detailTask)) {
                                            editingTaskId = detailTask.id
                                            creatingTask = false
                                        }
                                    },
                                    modifier = Modifier.aidenReadableWidth()
                                )
                            }
                        }
                    }
                    AidenScheduledScreenPage.LIST, AidenScheduledScreenPage.EDITOR -> {
                        PullToRefreshBox(
                            isRefreshing = isPullRefreshing,
                            onRefresh = {
                                scope.launch {
                                    isPullRefreshing = true
                                    try {
                                        refresh(showSpinner = false)
                                    } finally {
                                        isPullRefreshing = false
                                    }
                                }
                            },
                            modifier = Modifier.fillMaxSize().padding(padding)
                        ) {
                            AidenScheduledTaskList(
                                tasks = visibleTasks,
                                hasAnyTasks = tasks.isNotEmpty(),
                                query = query,
                                filter = filter,
                                isLoading = isLoading,
                                isConnected = client != null && connectionState == AidenConnectionState.CONNECTED,
                                canManage = client != null && connectionState == AidenConnectionState.CONNECTED && canWriteSchedules,
                                operationTaskId = operationTaskId,
                                errorMessage = errorMessage,
                                onQueryChanged = { query = it },
                                onFilterChanged = { filter = it },
                                onSelectTask = { selectedTaskId = it.id },
                                onToggleEnabled = ::toggle,
                                onRetry = { scope.launch { refresh(showSpinner = tasks.isEmpty()) } },
                                canEditTask = ::canEditTask,
                                onEditTask = { task ->
                                    if (canEditTask(task)) {
                                        editingTaskId = task.id
                                        creatingTask = false
                                    }
                                },
                                scheduledSettings = scheduledSettings,
                                settingsSaving = settingsSaving,
                                onToggleGlobalEnabled = { nextEnabled ->
                                    val activeClient = client ?: return@AidenScheduledTaskList
                                    val current = scheduledSettings ?: return@AidenScheduledTaskList
                                    if (settingsSaving || !hasCurrentAccess(AidenRemoteCapability.SCHEDULE_WRITE)) return@AidenScheduledTaskList
                                    settingsSaving = true
                                    errorMessage = null
                                    scope.launch {
                                        try {
                                            val updated = activeClient.updateScheduledSettings(
                                                current.revision,
                                                AidenScheduledSettingsMutation(enabled = nextEnabled, confirmedForeground = true)
                                            )
                                            if (isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_WRITE)) {
                                                retainSnapshot(tasks, updated)
                                            }
                                        } catch (error: Exception) {
                                            if (error !is CancellationException && isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_WRITE)) {
                                                errorMessage = error.message ?: resources.getString(R.string.scheduled_load_failed)
                                            }
                                        } finally {
                                            settingsSaving = false
                                        }
                                    }
                                },
                                onAskAiden = onAskAiden,
                                onCreateManual = if (canWriteSchedules) {
                                    {
                                        if (canCreateManual) {
                                            creatingTask = true
                                            editingTaskId = null
                                        }
                                    }
                                } else {
                                    null
                                },
                                machines = machines,
                                selectedMachineId = selectedMachineId ?: instanceId,
                                onSelectMachine = onSelectMachine,
                                modifier = Modifier.aidenReadableWidth()
                            )
                        }
                    }
                }
            }
        }
    }

    if (showRunNowConfirmation && selectedTask != null) {
        AlertDialog(
            onDismissRequest = { showRunNowConfirmation = false },
            title = { Text(stringResource(R.string.scheduled_run_confirm_title)) },
            text = { Text(stringResource(R.string.scheduled_run_confirm_body)) },
            dismissButton = {
                AidenTonalButton(
                    text = stringResource(R.string.action_cancel),
                    onClick = { showRunNowConfirmation = false }
                )
            },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.scheduled_run_now),
                    enabled = operationTaskId == null && canWriteSchedules && !selectedTask.running,
                    onClick = {
                        showRunNowConfirmation = false
                        executeRunNow(selectedTask)
                    }
                )
            },
            shape = AidenShape.Dialog,
            containerColor = palette.raised,
            titleContentColor = palette.foreground,
            textContentColor = palette.secondary
        )
    }

    if (showDeleteConfirmation && selectedTask != null) {
        AlertDialog(
            onDismissRequest = { if (operationTaskId == null) showDeleteConfirmation = false },
            title = { Text(stringResource(R.string.scheduled_delete_title, selectedTask.name)) },
            text = { Text(stringResource(R.string.scheduled_delete_body)) },
            dismissButton = {
                AidenTonalButton(
                    text = stringResource(R.string.action_cancel),
                    onClick = { showDeleteConfirmation = false },
                    enabled = operationTaskId == null
                )
            },
            confirmButton = {
                AidenDialogConfirmButton(
                    // Deleting waits for the desktop; the button holds the pending label.
                    text = if (operationTaskId == selectedTask.id && operationLabel != null) operationLabel!! else stringResource(R.string.action_delete),
                    destructive = true,
                    enabled = operationTaskId == null && canWriteSchedules,
                    onClick = confirmDelete@{
                        val activeClient = client ?: return@confirmDelete
                        if (operationTaskId != null || !hasCurrentAccess(AidenRemoteCapability.SCHEDULE_WRITE)) return@confirmDelete
                        val requestId = UUID.randomUUID()
                        operationTaskId = selectedTask.id
                        operationRequestId = requestId
                        operationLabel = resources.getString(R.string.scheduled_deleting)
                        scope.launch {
                            try {
                                activeClient.removeScheduledTask(selectedTask.id, selectedTask.revision)
                                if (!isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_WRITE)) return@launch
                                retainSnapshot(tasks.filterNot { it.id == selectedTask.id })
                                showDeleteConfirmation = false
                            } catch (error: Exception) {
                                if (error !is CancellationException && isCurrentRequest(activeClient, AidenRemoteCapability.SCHEDULE_WRITE)) {
                                    errorMessage = error.message ?: resources.getString(R.string.scheduled_delete_failed)
                                    showDeleteConfirmation = false
                                    refresh()
                                }
                            } finally {
                                if (aidenScheduledOperationCanClear(operationRequestId, requestId)) {
                                    operationTaskId = null
                                    operationRequestId = null
                                    operationLabel = null
                                }
                            }
                        }
                    }
                )
            },
            shape = AidenShape.Dialog,
            containerColor = palette.raised,
            titleContentColor = palette.foreground,
            textContentColor = palette.secondary
        )
    }
}

@Composable
internal fun AidenScheduledTaskList(
    tasks: List<AidenScheduledTask>,
    hasAnyTasks: Boolean,
    query: String,
    filter: AidenScheduledTaskFilter,
    isLoading: Boolean,
    isConnected: Boolean,
    canManage: Boolean,
    operationTaskId: String?,
    errorMessage: String?,
    onQueryChanged: (String) -> Unit,
    onFilterChanged: (AidenScheduledTaskFilter) -> Unit,
    onSelectTask: (AidenScheduledTask) -> Unit,
    onToggleEnabled: (AidenScheduledTask) -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    scheduledSettings: AidenScheduledSettings? = null,
    settingsSaving: Boolean = false,
    onToggleGlobalEnabled: ((Boolean) -> Unit)? = null,
    canEditTask: (AidenScheduledTask) -> Boolean = { false },
    onEditTask: (AidenScheduledTask) -> Unit = {},
    onAskAiden: ((String?) -> Unit)? = null,
    onCreateManual: (() -> Unit)? = null,
    machines: List<AidenScheduledMachineOption> = emptyList(),
    selectedMachineId: String? = null,
    onSelectMachine: ((String) -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val resources = LocalResources.current
    LazyColumn(
        modifier = modifier.fillMaxSize(),
        contentPadding = PaddingValues(bottom = 28.dp)
    ) {
        if (machines.size >= 2 && onSelectMachine != null) {
            item(key = "scheduled-machine-picker") {
                AidenScheduledMachinePickerStrip(
                    machines = machines,
                    selectedMachineId = selectedMachineId,
                    onSelectMachine = onSelectMachine,
                    modifier = Modifier.padding(top = 8.dp, bottom = 4.dp)
                )
            }
        }
        if (onAskAiden != null) {
            item(key = "scheduled-ask-aiden-banner") {
                AidenScheduledAskAidenCard(
                    canCreateManual = canManage && onCreateManual != null && operationTaskId == null,
                    onAskAiden = { onAskAiden(resources.getString(AidenScheduledTaskSuggestion.DEFAULT_ASK_AIDEN_PROMPT_RES)) },
                    onCreateManual = { onCreateManual?.invoke() },
                    modifier = Modifier.padding(horizontal = AidenUi.ScreenGutter, vertical = 8.dp)
                )
            }
        }
        item {
            Column(modifier = Modifier.padding(horizontal = AidenUi.ScreenGutter, vertical = 8.dp)) {
                if (onAskAiden == null) {
                    Text(
                        stringResource(R.string.scheduled_intro),
                        style = MaterialTheme.typography.bodyLarge,
                        color = palette.foreground
                    )
                    Spacer(Modifier.height(5.dp))
                    Text(
                        stringResource(R.string.scheduled_intro_review),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                }
                if (!isConnected) {
                    Spacer(Modifier.height(12.dp))
                    Surface(color = palette.raised, shape = MaterialTheme.shapes.medium) {
                        Row(
                            modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Icon(Icons.Outlined.CloudOff, null, tint = palette.secondary, modifier = Modifier.size(17.dp))
                            Spacer(Modifier.width(8.dp))
                            Text(stringResource(R.string.scheduled_offline), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                        }
                    }
                }
                if (scheduledSettings != null && onToggleGlobalEnabled != null) {
                    Spacer(Modifier.height(12.dp))
                    AidenGroupCard(
                        index = 0,
                        count = 1,
                        role = Role.Switch,
                        enabled = canManage && !settingsSaving,
                        onClick = { onToggleGlobalEnabled(!scheduledSettings.enabled) }
                    ) {
                        Column(Modifier.weight(1f)) {
                            Text(
                                stringResource(R.string.scheduled_global_title),
                                style = MaterialTheme.typography.bodyMedium,
                                fontWeight = FontWeight.Medium,
                                color = palette.foreground
                            )
                            Text(
                                stringResource(
                                    if (scheduledSettings.enabled) R.string.scheduled_global_enabled_body
                                    else R.string.scheduled_global_disabled_body
                                ),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary
                            )
                        }
                        Spacer(Modifier.width(12.dp))
                        Switch(
                            checked = scheduledSettings.enabled,
                            onCheckedChange = null,
                            enabled = canManage && !settingsSaving,
                            colors = aidenSwitchColors()
                        )
                    }
                }
                Spacer(Modifier.height(18.dp))
                AidenScheduleSearchField(query, onQueryChanged)
                Spacer(Modifier.height(12.dp))
                AidenScheduledTaskFilterRow(filter = filter, onFilterChanged = onFilterChanged)
                Spacer(Modifier.height(8.dp))
            }
        }

        if (errorMessage != null) {
            item {
                Surface(
                    color = MaterialTheme.colorScheme.errorContainer,
                    shape = MaterialTheme.shapes.medium,
                    modifier = Modifier.padding(horizontal = AidenUi.ScreenGutter, vertical = 8.dp)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(errorMessage, style = MaterialTheme.typography.bodySmall, color = palette.dangerText, modifier = Modifier.weight(1f))
                        if (isConnected) TextButton(contentPadding = AidenButtonDefaults.TextContentPadding, onClick = onRetry) { Text(stringResource(R.string.action_retry)) }
                    }
                }
            }
        }

        if (isLoading && !hasAnyTasks) {
            // Only a first read with nothing saved; saved tasks stay while they refresh.
            item(key = "scheduled-tasks-skeleton") {
                AidenSkeletonList(
                    count = 4,
                    loadingDescription = stringResource(R.string.scheduled_loading),
                    modifier = Modifier.padding(horizontal = 4.dp)
                )
            }
        } else if (tasks.isEmpty()) {
            item(key = "scheduled-empty") {
                AidenEmptyState(
                    icon = if (hasAnyTasks) Icons.Outlined.SearchOff else Icons.Outlined.Schedule,
                    title = if (hasAnyTasks) stringResource(R.string.scheduled_empty_filtered_title) else stringResource(R.string.scheduled_empty_title),
                    body = when {
                        hasAnyTasks -> stringResource(R.string.scheduled_empty_filtered_body)
                        onAskAiden != null -> stringResource(R.string.scheduled_empty_ask_body)
                        else -> stringResource(R.string.scheduled_empty_body)
                    },
                    modifier = if (!hasAnyTasks && onAskAiden != null) {
                        Modifier.fillMaxWidth().padding(vertical = 12.dp)
                    } else {
                        Modifier.fillParentMaxHeight()
                    }
                )
            }
            if (!hasAnyTasks && onAskAiden != null) {
                item(key = "scheduled-suggestions-heading") {
                    AidenSectionLabel(
                        text = stringResource(R.string.scheduled_suggestions_heading),
                        modifier = Modifier.padding(
                            start = AidenUi.ScreenGutter,
                            end = AidenUi.ScreenGutter,
                            top = 6.dp,
                            bottom = 8.dp
                        )
                    )
                }
                itemsIndexed(
                    items = AidenScheduledTaskSuggestion.ALL,
                    key = { _, suggestion -> "suggestion-${suggestion.id}" }
                ) { index, suggestion ->
                    AidenScheduledSuggestionRow(
                        suggestion = suggestion,
                        icon = when (suggestion.id) {
                            "daily-brief" -> Icons.Outlined.Schedule
                            "weekly-review" -> Icons.Outlined.Insights
                            else -> Icons.Outlined.NotificationsActive
                        },
                        index = index,
                        count = AidenScheduledTaskSuggestion.ALL.size,
                        onClick = { onAskAiden(resources.getString(suggestion.prefillPromptRes)) },
                        modifier = Modifier
                            .padding(horizontal = AidenUi.ScreenGutter)
                            .padding(bottom = if (index < AidenScheduledTaskSuggestion.ALL.lastIndex) AidenShape.GroupGap else 0.dp)
                    )
                }
            }
        }

        itemsIndexed(tasks, key = { _, task -> task.id }) { index, task ->
            AidenScheduledTaskRow(
                task = task,
                index = index,
                count = tasks.size,
                enabled = canManage && operationTaskId == null,
                operationInProgress = operationTaskId == task.id,
                canEdit = canManage && operationTaskId == null && canEditTask(task),
                onClick = { onSelectTask(task) },
                onEdit = { onEditTask(task) },
                onToggleEnabled = { onToggleEnabled(task) },
                modifier = Modifier
                    .padding(horizontal = AidenUi.ScreenGutter)
                    .padding(bottom = if (index < tasks.lastIndex) AidenShape.GroupGap else 0.dp)
            )
        }
    }
}

/** Connected All / Active / Paused status filter. */
@Composable
internal fun AidenScheduledTaskFilterRow(
    filter: AidenScheduledTaskFilter,
    onFilterChanged: (AidenScheduledTaskFilter) -> Unit
) {
    val segmentDescriptions = AidenScheduledTaskFilter.entries.associateWith {
        stringResource(R.string.scheduled_filter_cd, it.title)
    }
    AidenSegmentedPillRow(
        options = AidenScheduledTaskFilter.entries,
        selected = filter,
        onSelect = onFilterChanged,
        label = { it.title },
        segmentContentDescription = { segmentDescriptions.getValue(it) }
    )
}

@Composable
internal fun AidenScheduleSearchField(value: String, onValueChanged: (String) -> Unit) {
    val palette = AidenTheme.palette
    val searchLabel = stringResource(R.string.scheduled_search)
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .clip(MaterialTheme.shapes.medium)
            .background(MaterialTheme.colorScheme.surfaceContainerLow)
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Icon(Icons.Outlined.Search, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(19.dp))
        Spacer(Modifier.width(9.dp))
        BasicTextField(
            value = value,
            onValueChange = onValueChanged,
            singleLine = true,
            textStyle = MaterialTheme.typography.bodyMedium.copy(color = palette.foreground),
            cursorBrush = SolidColor(palette.accent),
            modifier = Modifier
                .weight(1f)
                .semantics { contentDescription = searchLabel },
            decorationBox = { inner ->
                Box {
                    if (value.isEmpty()) Text(searchLabel, style = MaterialTheme.typography.bodyMedium, color = palette.secondary)
                    inner()
                }
            }
        )
        if (value.isNotEmpty()) {
            IconButton(onClick = { onValueChanged("") }, modifier = Modifier.size(32.dp)) {
                Icon(Icons.Default.Close, contentDescription = stringResource(R.string.action_clear_search), tint = palette.secondary, modifier = Modifier.size(17.dp))
            }
        }
    }
}

@Composable
private fun AidenScheduledTaskRow(
    task: AidenScheduledTask,
    index: Int,
    count: Int,
    enabled: Boolean,
    operationInProgress: Boolean,
    canEdit: Boolean,
    onClick: () -> Unit,
    onEdit: () -> Unit,
    onToggleEnabled: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    AidenGroupCard(
        index = index,
        count = count,
        onClick = onClick,
        modifier = modifier,
        contentPadding = PaddingValues(start = 14.dp, end = 12.dp, top = 12.dp, bottom = 12.dp),
        horizontalArrangement = Arrangement.Start
    ) {
        Box(
            modifier = Modifier.size(34.dp).clip(CircleShape).background(MaterialTheme.colorScheme.surfaceContainerHigh),
            contentAlignment = Alignment.Center
        ) {
            if (operationInProgress) {
                AidenActivityDot(color = palette.accent)
            } else {
                Icon(
                    if (task.enabled) Icons.Outlined.Schedule else Icons.Outlined.PauseCircle,
                    contentDescription = null,
                    tint = if (task.enabled) palette.accent else palette.secondary,
                    modifier = Modifier.size(19.dp)
                )
            }
        }
        Spacer(Modifier.width(12.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(
                task.name,
                style = MaterialTheme.typography.titleMedium,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            Spacer(Modifier.height(3.dp))
            Text(
                AidenScheduledTaskPresentation.schedule(task),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
        Spacer(Modifier.width(8.dp))
        if (canEdit) {
            IconButton(onClick = onEdit) {
                Icon(
                    Icons.Outlined.Edit,
                    contentDescription = stringResource(R.string.scheduled_editor_edit_cd, task.name),
                    tint = palette.secondary,
                    modifier = Modifier.size(19.dp)
                )
            }
        }
        when (val trailing = aidenScheduledRowTrailing(task)) {
            AidenScheduledRowTrailing.Running -> {
                Text(
                    text = stringResource(R.string.scheduled_running),
                    style = MaterialTheme.typography.labelMedium,
                    fontWeight = FontWeight.Medium,
                    color = palette.foreground,
                    modifier = Modifier.padding(horizontal = 6.dp)
                )
            }
            is AidenScheduledRowTrailing.Toggle -> {
                if (trailing.lastRunFailed) {
                    val failedCd = stringResource(R.string.scheduled_last_run_failed_cd)
                    Text(
                        text = stringResource(R.string.scheduled_last_run_failed),
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = FontWeight.Medium,
                        color = palette.dangerText,
                        modifier = Modifier
                            .padding(end = 6.dp)
                            .semantics { contentDescription = failedCd }
                    )
                }
                val toggleDescription = if (trailing.enabled) {
                    stringResource(R.string.scheduled_pause_cd, task.name)
                } else {
                    stringResource(R.string.scheduled_resume_cd, task.name)
                }
                Switch(
                    checked = trailing.enabled,
                    onCheckedChange = { onToggleEnabled() },
                    enabled = enabled,
                    colors = aidenSwitchColors(),
                    modifier = Modifier.semantics { contentDescription = toggleDescription }
                )
            }
        }
    }
}

@Composable
private fun AidenScheduledMachinePickerStrip(
    machines: List<AidenScheduledMachineOption>,
    selectedMachineId: String?,
    onSelectMachine: (String) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val pickerCd = stringResource(R.string.scheduled_machine_picker_cd)
    val offlineLabel = stringResource(R.string.machine_status_offline)
    Row(
        modifier = modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = AidenUi.ScreenGutter)
            .semantics { contentDescription = pickerCd },
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        machines.forEach { machine ->
            val selected = machine.id == selectedMachineId
            val interaction = remember { MutableInteractionSource() }
            Surface(
                shape = CircleShape,
                color = if (selected) palette.accentFill.fill else palette.raised,
                contentColor = if (selected) palette.accentFill.content else palette.foreground,
                modifier = Modifier
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .tactilePress(interaction)
                    .selectable(
                        selected = selected,
                        interactionSource = interaction,
                        indication = null,
                        role = Role.RadioButton,
                        onClick = { onSelectMachine(machine.id) }
                    )
                    .semantics {
                        if (machine.isOffline) stateDescription = offlineLabel
                    }
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp)
                ) {
                    Text(
                        text = machine.name,
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                        color = if (selected) palette.accentFill.content else palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.widthIn(max = 180.dp)
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenScheduledAskAidenCard(
    canCreateManual: Boolean,
    onAskAiden: () -> Unit,
    onCreateManual: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Surface(
        color = palette.raised,
        shape = RoundedCornerShape(AidenShape.GroupOuter),
        modifier = modifier.fillMaxWidth()
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    text = stringResource(R.string.scheduled_ask_banner_title),
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground
                )
                Text(
                    text = stringResource(R.string.scheduled_ask_banner_body),
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary
                )
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                AidenPrimaryButton(
                    text = stringResource(R.string.scheduled_ask_aiden_cta),
                    onClick = onAskAiden,
                    leadingIcon = Icons.Outlined.AutoAwesome
                )
                if (canCreateManual) {
                    AidenTonalButton(
                        text = stringResource(R.string.scheduled_setup_manually_cta),
                        onClick = onCreateManual
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenScheduledSuggestionRow(
    suggestion: AidenScheduledTaskSuggestion,
    icon: ImageVector,
    index: Int,
    count: Int,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    AidenGroupCard(
        index = index,
        count = count,
        onClick = onClick,
        modifier = modifier,
        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 12.dp)
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = palette.accent,
            modifier = Modifier.size(20.dp)
        )
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(3.dp)
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Text(
                    text = stringResource(suggestion.titleRes),
                    style = MaterialTheme.typography.bodyLarge,
                    fontWeight = FontWeight.Medium,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f)
                )
                Text(
                    text = stringResource(suggestion.cadenceLabelRes),
                    style = MaterialTheme.typography.labelSmall,
                    color = palette.secondary,
                    maxLines = 1
                )
            }
            Text(
                text = stringResource(suggestion.subtitleRes),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary
            )
        }
    }
}

@Composable
private fun AidenScheduledTaskDetail(
    task: AidenScheduledTask,
    runs: List<AidenScheduledRun>,
    runsLoading: Boolean,
    isConnected: Boolean,
    canManage: Boolean,
    operationInProgress: Boolean,
    pendingLabel: String?,
    errorMessage: String?,
    acceptedRunMessage: String?,
    onDismissAcceptedRun: () -> Unit,
    onToggleEnabled: () -> Unit,
    onRunNow: () -> Unit,
    onDelete: () -> Unit,
    canEdit: Boolean,
    onEdit: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Column(
        modifier = modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 10.dp)
    ) {
        if (acceptedRunMessage != null) {
            Surface(
                color = palette.success.copy(alpha = 0.14f),
                shape = MaterialTheme.shapes.medium,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(bottom = 12.dp)
                    .semantics { liveRegion = LiveRegionMode.Polite }
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 12.dp, end = 4.dp, top = 8.dp, bottom = 8.dp)
                ) {
                    Icon(
                        Icons.Outlined.CheckCircle,
                        contentDescription = null,
                        tint = palette.success,
                        modifier = Modifier.size(18.dp)
                    )
                    Spacer(Modifier.width(8.dp))
                    Text(
                        text = acceptedRunMessage,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.foreground,
                        modifier = Modifier.weight(1f)
                    )
                    IconButton(onClick = onDismissAcceptedRun) {
                        Icon(
                            Icons.Default.Close,
                            contentDescription = stringResource(R.string.action_close),
                            tint = palette.secondary,
                            modifier = Modifier.size(16.dp)
                        )
                    }
                }
            }
        }
        Surface(color = palette.raised, shape = MaterialTheme.shapes.large) {
            Column(modifier = Modifier.fillMaxWidth().padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                AidenTaskMetadataRow(stringResource(R.string.scheduled_meta_status), AidenScheduledTaskPresentation.status(task))
                AidenTaskMetadataRow(stringResource(R.string.scheduled_meta_schedule), AidenScheduledTaskPresentation.schedule(task))
                AidenTaskMetadataRow(stringResource(R.string.scheduled_meta_timezone), task.timezone)
                AidenTaskMetadataRow(stringResource(R.string.scheduled_meta_access), task.permission.title)
                val resources = LocalResources.current
                task.mcpAccessSummaryText(
                    legacyAllLabel = stringResource(R.string.scheduled_editor_connectors_legacy_all),
                    noneLabel = stringResource(R.string.scheduled_editor_connectors_none),
                    selectedCountLabel = { count ->
                        resources.getQuantityString(R.plurals.scheduled_editor_connectors_selected_count, count, count)
                    }
                )?.let { summary ->
                    AidenTaskMetadataRow(stringResource(R.string.scheduled_meta_connectors), summary)
                }
                if (task.mode == AidenScheduledTaskMode.LLM) AidenTaskMetadataRow(stringResource(R.string.scheduled_meta_type), stringResource(R.string.scheduled_type_ask_aiden))
                AidenScheduledTaskPresentation.timestamp(task.nextRunAt)?.let { AidenTaskMetadataRow(stringResource(R.string.scheduled_meta_next_run), it) }
                AidenScheduledTaskPresentation.timestamp(task.lastRunAt)?.let { AidenTaskMetadataRow(stringResource(R.string.scheduled_meta_last_run), it) }
            }
        }

        task.prompt?.takeIf { it.isNotBlank() }?.let { prompt ->
            Spacer(Modifier.height(AidenUi.SectionGap))
            AidenSectionLabel(stringResource(R.string.scheduled_section_instructions))
            Spacer(Modifier.height(9.dp))
            Surface(color = MaterialTheme.colorScheme.surfaceContainerLow, shape = MaterialTheme.shapes.medium) {
                SelectionContainer {
                    Text(prompt, style = MaterialTheme.typography.bodyMedium, color = palette.foreground, modifier = Modifier.fillMaxWidth().padding(14.dp))
                }
            }
        }

        Spacer(Modifier.height(AidenUi.SectionGap))
        AidenSectionLabel(stringResource(R.string.scheduled_section_controls))
        Spacer(Modifier.height(9.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            AidenPrimaryButton(
                text = when {
                    pendingLabel != null && operationInProgress -> pendingLabel
                    task.running -> stringResource(R.string.scheduled_running)
                    else -> stringResource(R.string.scheduled_run_now)
                },
                onClick = onRunNow,
                enabled = canManage && !operationInProgress && !task.running,
                leadingIcon = Icons.Default.PlayArrow
            )
            AidenTonalButton(
                text = if (task.enabled) stringResource(R.string.scheduled_pause) else stringResource(R.string.scheduled_resume),
                onClick = onToggleEnabled,
                enabled = canManage && !operationInProgress,
                leadingIcon = if (task.enabled) Icons.Default.Pause else Icons.Default.PlayArrow
            )
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            AidenTonalButton(
                text = stringResource(R.string.action_edit),
                onClick = onEdit,
                enabled = canManage && !operationInProgress && canEdit,
                leadingIcon = Icons.Default.Edit
            )
            TextButton(
                onClick = onDelete,
                enabled = canManage && !operationInProgress,
                shape = AidenShape.Button,
                colors = ButtonDefaults.textButtonColors(contentColor = palette.dangerText),
                contentPadding = PaddingValues(horizontal = 0.dp)
            ) { Text(stringResource(R.string.scheduled_delete_automation)) }
        }
        if (canManage && task.usesLegacyInheritedMcpAccess && !canEdit) {
            Text(
                stringResource(R.string.scheduled_editor_legacy_edit_unavailable),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary
            )
        }

        if (!isConnected) {
            Text(stringResource(R.string.scheduled_connect_to_manage), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
        } else if (!canManage) {
            Text(stringResource(R.string.scheduled_read_only), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
        }
        if (errorMessage != null) {
            Spacer(Modifier.height(8.dp))
            Text(errorMessage, style = MaterialTheme.typography.bodySmall, color = palette.dangerText)
        }

        Spacer(Modifier.height(AidenUi.SectionGap))
        AidenSectionLabel(stringResource(R.string.scheduled_section_recent_runs))
        Spacer(Modifier.height(9.dp))
        if (runsLoading && runs.isEmpty()) {
            AidenSkeletonList(count = 3, leading = false, loadingDescription = stringResource(R.string.scheduled_loading_runs))
        } else if (runs.isEmpty()) {
            Text(stringResource(R.string.scheduled_no_runs), style = MaterialTheme.typography.bodyMedium, color = palette.secondary)
        } else {
            runs.take(20).forEach { run ->
                Surface(color = Color.Transparent, shape = MaterialTheme.shapes.medium) {
                    Row(modifier = Modifier.fillMaxWidth().padding(vertical = 9.dp), verticalAlignment = Alignment.Top) {
                        Icon(
                            if (run.status == "succeeded") Icons.Outlined.CheckCircle else Icons.Outlined.ErrorOutline,
                            contentDescription = null,
                            tint = if (run.status == "succeeded") palette.success else palette.warning,
                            modifier = Modifier.size(18.dp)
                        )
                        Spacer(Modifier.width(10.dp))
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                AidenScheduledTaskPresentation.timestamp(run.startedAt) ?: run.status,
                                style = MaterialTheme.typography.bodyMedium,
                                color = palette.foreground
                            )
                            run.summary?.takeIf { it.isNotBlank() }?.let { summary ->
                                Spacer(Modifier.height(3.dp))
                                SelectionContainer {
                                    Text(summary, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                                }
                            }
                            run.errorCode?.takeIf { it.isNotBlank() }?.let { code ->
                                Spacer(Modifier.height(3.dp))
                                Text(code, style = MaterialTheme.typography.labelSmall, color = palette.dangerText)
                            }
                        }
                    }
                }
            }
        }
        Spacer(Modifier.height(28.dp))
    }
}

/** [tasks] with the task sharing [replacement]'s id swapped for it, order kept. */
internal fun aidenScheduledTasksReplacing(
    tasks: List<AidenScheduledTask>,
    replacement: AidenScheduledTask
): List<AidenScheduledTask> = tasks.map { if (it.id == replacement.id) replacement else it }

@Composable
private fun AidenTaskMetadataRow(label: String, value: String) {
    val palette = AidenTheme.palette
    Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        Text(label, style = MaterialTheme.typography.bodySmall, color = palette.secondary, modifier = Modifier.width(76.dp))
        Text(value, style = MaterialTheme.typography.bodyMedium, color = palette.foreground, modifier = Modifier.weight(1f))
    }
}
