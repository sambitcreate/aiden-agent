package sbtbiswas.AidenOnTheGo.features.scheduled

import android.text.format.DateFormat
import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.ExpandLess
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.filled.Remove
import androidx.compose.material.icons.outlined.Lock
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenModelCatalog
import sbtbiswas.AidenOnTheGo.models.AidenScheduledCadence
import sbtbiswas.AidenOnTheGo.models.AidenScheduledMcpServer
import sbtbiswas.AidenOnTheGo.models.AidenScheduledScript
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTask
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskDraft
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskDraftIssue
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskEditorController
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskMode
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskMutationTransport
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskPermission
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskPresentation
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskSaveOutcome
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.models.cadence
import sbtbiswas.AidenOnTheGo.models.usesLegacyInheritedMcpAccess
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSegmentedPillRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenCheckboxColors
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.aidenSwitchColors
import sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors
import java.time.Instant
import java.time.LocalTime
import java.time.ZoneId
import java.time.chrono.IsoChronology
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeFormatterBuilder
import java.time.format.FormatStyle
import java.util.Locale
import java.util.TimeZone

internal val AidenScheduledTaskDraftSaver: Saver<AidenScheduledTaskDraft, String> = Saver(
    save = { it.toSavedStateJson() },
    restore = { AidenScheduledTaskDraft.fromSavedStateJson(it) }
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenScheduledTaskEditorScreen(
    task: AidenScheduledTask?,
    transport: AidenScheduledTaskMutationTransport?,
    onDismiss: () -> Unit,
    onSaved: (AidenScheduledTask) -> Unit,
    modifier: Modifier = Modifier,
    workspaceChoices: List<AidenWorkspace> = emptyList(),
    scripts: List<AidenScheduledScript> = emptyList(),
    mcpServers: List<AidenScheduledMcpServer> = emptyList(),
    hasCurrentMcpInventory: Boolean = false,
    canWrite: Boolean = true,
    defaultTimezone: String = TimeZone.getDefault().id,
    initialDraft: AidenScheduledTaskDraft? = null,
    modelCatalog: AidenModelCatalog? = null,
    idempotencyKeys: MutableMap<String, String>? = null
) {
    val palette = AidenTheme.palette
    val context = LocalContext.current
    val resources = LocalResources.current
    val locale = LocalConfiguration.current.locales[0]
    val is24Hour = DateFormat.is24HourFormat(context)
    val haptics = LocalAidenHaptics.current
    val reduceMotion = aidenReduceMotion()
    val scope = rememberCoroutineScope()

    val resolvedInitialDraft = remember(task?.id, task?.revision) {
        initialDraft ?: if (task != null) {
            AidenScheduledTaskDraft.fromTask(task, mcpServers.takeIf { hasCurrentMcpInventory })
        } else {
            AidenScheduledTaskDraft.newManualDefault(defaultTimezone)
        }
    }
    var baselineDraft by rememberSaveable(
        task?.id,
        task?.revision,
        stateSaver = AidenScheduledTaskDraftSaver
    ) { mutableStateOf(resolvedInitialDraft) }
    var draft by rememberSaveable(
        task?.id,
        task?.revision,
        stateSaver = AidenScheduledTaskDraftSaver
    ) { mutableStateOf(resolvedInitialDraft) }
    var appliedCatalogDefaults by rememberSaveable(task?.id, task?.revision) { mutableStateOf(false) }
    var advancedExpanded by rememberSaveable(task?.id, task?.revision) {
        mutableStateOf(resolvedInitialDraft.cadence.kind == AidenScheduledCadence.Kind.CUSTOM)
    }
    var loadedMcpServers by remember(mcpServers, hasCurrentMcpInventory) {
        mutableStateOf(if (hasCurrentMcpInventory) mcpServers else emptyList())
    }
    var mcpInventoryKnown by remember(hasCurrentMcpInventory) { mutableStateOf(hasCurrentMcpInventory) }
    var scriptChoices by remember(scripts) { mutableStateOf(scripts) }
    var isSaving by remember { mutableStateOf(false) }
    var actionError by remember { mutableStateOf<String?>(null) }
    var actionErrorIssue by remember { mutableStateOf<AidenScheduledTaskDraftIssue?>(null) }
    var isReviewing by rememberSaveable(task?.id, task?.revision) { mutableStateOf(false) }
    var showDiscardConfirmation by rememberSaveable(task?.id, task?.revision) { mutableStateOf(false) }
    val isDirty = draft.isDirtyComparedTo(baselineDraft)
    val localIdempotencyKeys = remember(task?.id, transport) { mutableMapOf<String, String>() }
    val controllerIdempotencyKeys = idempotencyKeys ?: localIdempotencyKeys
    val fallbackErrorMessage = stringResource(R.string.scheduled_editor_save_failed)
    val connectToSaveMessage = stringResource(R.string.scheduled_editor_connect_to_save)
    val writeRequiredMessage = stringResource(R.string.scheduled_editor_write_required)
    val alreadySavingMessage = stringResource(R.string.scheduled_editor_already_saving)

    LaunchedEffect(transport) {
        val loaded = try {
            transport?.loadMcpServers()
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            null
        }
        if (loaded != null) {
            loadedMcpServers = loaded
            mcpInventoryKnown = true
        }
    }

    LaunchedEffect(draft.mode, draft.workspaceId, transport) {
        if (draft.mode != AidenScheduledTaskMode.SCRIPT) return@LaunchedEffect
        val loaded = try {
            transport?.loadScripts(draft.workspaceId)
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            null
        }
        if (loaded != null) scriptChoices = loaded
    }

    LaunchedEffect(modelCatalog, canWrite) {
        if (!canWrite || appliedCatalogDefaults) return@LaunchedEffect
        val catalog = modelCatalog ?: return@LaunchedEffect
        val defaultProvider = catalog.defaults["providerId"]
        val defaultModel = catalog.defaults["modelId"]
        var nextDraft = draft
        var nextBaseline = baselineDraft
        if (nextDraft.providerId == null && defaultProvider != null) {
            nextDraft = nextDraft.copy(providerId = defaultProvider)
            if (nextBaseline.providerId == null) {
                nextBaseline = nextBaseline.copy(providerId = defaultProvider)
            }
        }
        if (nextDraft.modelId == null && defaultModel != null) {
            nextDraft = nextDraft.copy(modelId = defaultModel)
            if (nextBaseline.modelId == null) {
                nextBaseline = nextBaseline.copy(modelId = defaultModel)
            }
        }
        appliedCatalogDefaults = true
        if (nextBaseline != baselineDraft) baselineDraft = nextBaseline
        if (nextDraft != draft) draft = nextDraft
    }

    val allProviders = modelCatalog?.providers.orEmpty()
    val visibleProviders = modelCatalog?.visibleProviders.orEmpty()
    val selectedProvider = allProviders.firstOrNull { it.id == draft.providerId }
    val availableModels = selectedProvider?.visibleModels.orEmpty()
    val currentHiddenProvider = selectedProvider?.takeIf { it.visibleModels.isEmpty() }
    val currentHiddenModel = selectedProvider?.models?.firstOrNull { it.id == draft.modelId && it.isHidden }
    val selectedModel = selectedProvider?.models?.firstOrNull { it.id == draft.modelId }

    val currentMcpServers = if (mcpInventoryKnown) loadedMcpServers else null
    val controller = remember(
        task?.id,
        task?.revision,
        transport,
        mcpInventoryKnown,
        loadedMcpServers,
        canWrite,
        controllerIdempotencyKeys
    ) {
        AidenScheduledTaskEditorController(
            transport = transport,
            replacing = task,
            currentMcpServers = currentMcpServers,
            canWrite = canWrite,
            fallbackErrorMessage = fallbackErrorMessage,
            unavailableMessage = connectToSaveMessage,
            writeRequiredMessage = writeRequiredMessage,
            alreadySavingMessage = alreadySavingMessage,
            idempotencyKeys = controllerIdempotencyKeys
        )
    }

    val validationIssue = controller.validationIssue(draft)
    val validationText = validationIssue?.let { stringResource(it.labelRes()) }
    val actionIssue = actionErrorIssue
    val actionFailure = actionError
    val actionErrorText = when {
        actionIssue != null -> stringResource(actionIssue.labelRes())
        actionFailure != null -> actionFailure
        else -> null
    }
    val errorText = actionErrorText ?: validationText

    val localPreview = remember(draft.schedule, draft.timezone) { draft.nextRunInstants(3) }
    var serverPreview by remember(draft.schedule, draft.timezone, transport) {
        mutableStateOf<List<Instant>?>(null)
    }
    LaunchedEffect(draft.schedule, draft.timezone, transport) {
        val activeTransport = transport ?: return@LaunchedEffect
        val schedule = draft.schedule.trim()
        val timezone = draft.timezone.trim()
        if (schedule.isEmpty() || timezone.isEmpty()) return@LaunchedEffect
        delay(300)
        val preview = try {
            activeTransport.previewSchedule(schedule, timezone, 3)
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            null
        }
        if (preview != null) serverPreview = preview
    }
    val previewRuns = serverPreview ?: localPreview
    val previewZone = remember(draft.timezone) {
        runCatching { ZoneId.of(draft.timezone.trim()) }.getOrElse { ZoneId.systemDefault() }
    }
    val previewFormatter = remember(locale, is24Hour) {
        aidenPreviewDateTimeFormatter(locale, is24Hour)
    }

    fun submit() {
        if (isSaving || validationIssue != null) return
        actionError = null
        actionErrorIssue = null
        isSaving = true
        scope.launch {
            try {
                when (val outcome = controller.save(draft)) {
                    is AidenScheduledTaskSaveOutcome.Saved -> {
                        isReviewing = false
                        haptics.success()
                        onSaved(outcome.task)
                    }
                    is AidenScheduledTaskSaveOutcome.Failed -> {
                        haptics.error()
                        actionErrorIssue = outcome.issue
                        actionError = outcome.message
                    }
                }
            } finally {
                isSaving = false
            }
        }
    }

    fun requestClose() {
        if (isSaving) return
        when {
            isReviewing -> isReviewing = false
            isDirty -> showDiscardConfirmation = true
            else -> onDismiss()
        }
    }

    BackHandler(enabled = isSaving || isReviewing || isDirty) {
        requestClose()
    }

    if (showDiscardConfirmation) {
        AlertDialog(
            onDismissRequest = { showDiscardConfirmation = false },
            title = { Text(stringResource(R.string.scheduled_editor_discard_title)) },
            text = { Text(stringResource(R.string.scheduled_editor_discard_body)) },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.scheduled_editor_discard_confirm),
                    destructive = true,
                    onClick = {
                        showDiscardConfirmation = false
                        onDismiss()
                    }
                )
            },
            dismissButton = {
                AidenDialogDismissButton(
                    text = stringResource(R.string.scheduled_editor_keep_editing),
                    onClick = { showDiscardConfirmation = false }
                )
            },
            shape = AidenShape.Dialog,
            containerColor = palette.raised,
            titleContentColor = palette.foreground,
            textContentColor = palette.secondary
        )
    }

    Scaffold(
        modifier = modifier,
        containerColor = palette.canvas,
        topBar = {
            TopAppBar(
                title = {
                    Text(
                        stringResource(
                            when {
                                isReviewing -> R.string.scheduled_editor_review_step_title
                                task == null -> R.string.scheduled_editor_new_title
                                else -> R.string.scheduled_editor_edit_title
                            }
                        ),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                },
                navigationIcon = {
                    IconButton(onClick = ::requestClose) {
                        Icon(
                            Icons.AutoMirrored.Filled.ArrowBack,
                            contentDescription = stringResource(R.string.action_back),
                            tint = palette.foreground
                        )
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(
                    containerColor = palette.canvas,
                    titleContentColor = palette.foreground
                )
            )
        }
    ) { padding ->
        if (!canWrite) {
            AidenEmptyState(
                icon = Icons.Outlined.Lock,
                title = stringResource(R.string.scheduled_editor_access_required_title),
                body = stringResource(R.string.scheduled_editor_access_required_body),
                modifier = Modifier.fillMaxSize().padding(padding)
            )
        } else if (isReviewing) {
            val workspaceChoicesForReview = aidenWorkspaceChoicesForSchedule(workspaceChoices, draft.workspaceId)
            val selectedWorkspaceLabel = draft.workspaceId?.let { id ->
                workspaceChoicesForReview.firstOrNull { it.id == id }?.name
                    ?: stringResource(R.string.scheduled_editor_unavailable_workspace)
            } ?: stringResource(R.string.scheduled_editor_no_workspace)
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .imePadding()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = AidenUi.ScreenGutter, vertical = 10.dp),
                verticalArrangement = Arrangement.spacedBy(18.dp)
            ) {
                AidenScheduledEditorSection(title = stringResource(R.string.scheduled_editor_review_your_task)) {
                    AidenScheduledReviewRow(
                        stringResource(R.string.scheduled_editor_review_task_label),
                        draft.name.trim()
                    )
                    AidenScheduledReviewRow(
                        stringResource(R.string.scheduled_editor_review_schedule_label),
                        AidenScheduledTaskPresentation.cadence(draft.schedule)
                    )
                    AidenScheduledReviewRow(
                        stringResource(R.string.scheduled_editor_review_timezone_label),
                        draft.timezone.trim()
                    )
                    AidenScheduledReviewRow(
                        stringResource(R.string.scheduled_editor_review_mode_label),
                        stringResource(
                            if (draft.mode == AidenScheduledTaskMode.LLM) R.string.scheduled_editor_mode_ask_aiden
                            else R.string.scheduled_editor_mode_run_script
                        )
                    )
                    AidenScheduledReviewRow(
                        stringResource(R.string.scheduled_editor_review_workspace_label),
                        selectedWorkspaceLabel
                    )
                    AidenScheduledReviewRow(
                        stringResource(R.string.scheduled_editor_review_permission_label),
                        stringResource(
                            if (draft.permission == AidenScheduledTaskPermission.READ_ONLY) R.string.scheduled_editor_permission_read_only
                            else R.string.scheduled_editor_permission_full
                        )
                    )
                    if (draft.mode == AidenScheduledTaskMode.LLM) {
                        AidenScheduledReviewRow(
                            stringResource(R.string.scheduled_editor_review_provider_label),
                            selectedProvider?.label ?: stringResource(R.string.scheduled_editor_app_default)
                        )
                        AidenScheduledReviewRow(
                            stringResource(R.string.scheduled_editor_review_model_label),
                            selectedModel?.label ?: stringResource(R.string.scheduled_editor_app_default)
                        )
                        AidenScheduledReviewRow(
                            stringResource(R.string.scheduled_editor_review_connectors_label),
                            draft.mcpAccessReviewSummary(
                                currentMcpServers = loadedMcpServers,
                                noConnectorsLabel = stringResource(R.string.scheduled_editor_connectors_none),
                                unavailableConnectionFormat = { id ->
                                    resources.getString(R.string.scheduled_editor_unavailable_connection_with_id, id)
                                }
                            )
                        )
                    } else {
                        AidenScheduledReviewRow(
                            stringResource(R.string.scheduled_editor_review_script_label),
                            draft.scriptId?.let { id ->
                                scriptChoices.firstOrNull { it.id == id }?.name
                                    ?: stringResource(R.string.scheduled_editor_script_unavailable)
                            } ?: stringResource(R.string.scheduled_editor_script_none)
                        )
                    }
                    AidenScheduledReviewRow(
                        stringResource(R.string.scheduled_editor_review_notifications_label),
                        stringResource(
                            if (draft.notify) R.string.scheduled_editor_review_notifications_on
                            else R.string.scheduled_editor_review_notifications_off
                        )
                    )
                }
                if (draft.mode == AidenScheduledTaskMode.LLM && draft.prompt.trim().isNotEmpty()) {
                    AidenScheduledEditorSection(title = stringResource(R.string.scheduled_editor_review_what_title)) {
                        Text(
                            draft.prompt.trim(),
                            style = MaterialTheme.typography.bodyMedium,
                            color = palette.foreground
                        )
                    }
                }
                Text(
                    stringResource(R.string.scheduled_editor_review_confirm_note),
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary
                )
                AidenScheduledEditorErrorBanner(errorText)
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    AidenTonalButton(
                        text = stringResource(R.string.scheduled_editor_review_back),
                        onClick = { if (!isSaving) isReviewing = false },
                        enabled = !isSaving,
                        modifier = Modifier.weight(1f)
                    )
                    AidenPrimaryButton(
                        text = if (isSaving) {
                            stringResource(R.string.scheduled_editor_saving)
                        } else if (task == null) {
                            stringResource(R.string.scheduled_editor_review_create)
                        } else {
                            stringResource(R.string.scheduled_editor_review_save)
                        },
                        onClick = ::submit,
                        enabled = !isSaving && validationIssue == null,
                        leadingIcon = Icons.Default.Check,
                        modifier = Modifier.weight(1f).heightIn(min = AidenUi.MinimumTouchTarget)
                    )
                }
                Spacer(Modifier.height(24.dp))
            }
        } else {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .imePadding()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = AidenUi.ScreenGutter, vertical = 10.dp),
                verticalArrangement = Arrangement.spacedBy(18.dp)
            ) {
                AidenScheduledEditorSection(title = stringResource(R.string.scheduled_editor_section_task)) {
                    TextField(
                        value = draft.name,
                        onValueChange = { draft = draft.copy(name = it.take(120)) },
                        label = { Text(stringResource(R.string.scheduled_editor_name_label)) },
                        placeholder = { Text(stringResource(R.string.scheduled_editor_name_placeholder)) },
                        singleLine = true,
                        colors = aidenTextFieldColors(),
                        shape = MaterialTheme.shapes.large,
                        keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                        modifier = Modifier.fillMaxWidth()
                    )
                    Text(
                        stringResource(R.string.scheduled_editor_mode_label),
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.secondary
                    )
                    val modeLabels = mapOf(
                        AidenScheduledTaskMode.LLM to stringResource(R.string.scheduled_editor_mode_ask_aiden),
                        AidenScheduledTaskMode.SCRIPT to stringResource(R.string.scheduled_editor_mode_run_script)
                    )
                    AidenSegmentedPillRow(
                        options = listOf(AidenScheduledTaskMode.LLM, AidenScheduledTaskMode.SCRIPT),
                        selected = draft.mode,
                        onSelect = { mode ->
                            val next = draft.copy(mode = mode)
                            if (mode == AidenScheduledTaskMode.SCRIPT) {
                                next.mcpServerIds = emptySet()
                                next.permission = AidenScheduledTaskPermission.FULL
                            }
                            draft = next
                        },
                        label = { modeLabels.getValue(it) }
                    )
                    if (draft.mode == AidenScheduledTaskMode.LLM) {
                        TextField(
                            value = draft.prompt,
                            onValueChange = { draft = draft.copy(prompt = it.take(32_768)) },
                            label = { Text(stringResource(R.string.scheduled_editor_prompt_label)) },
                            placeholder = { Text(stringResource(R.string.scheduled_editor_prompt_placeholder)) },
                            minLines = 4,
                            maxLines = 10,
                            colors = aidenTextFieldColors(),
                            shape = MaterialTheme.shapes.large,
                            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                            modifier = Modifier.fillMaxWidth()
                        )
                    } else {
                        val chooseScriptLabel = stringResource(R.string.scheduled_editor_script_choose)
                        val unavailableScriptLabel = stringResource(R.string.scheduled_editor_script_unavailable)
                        val scriptOptions = buildList {
                            add("" to chooseScriptLabel)
                            scriptChoices.forEach { add(it.id to it.name) }
                            val selectedId = draft.scriptId
                            if (selectedId != null && scriptChoices.none { it.id == selectedId }) {
                                add(selectedId to unavailableScriptLabel)
                            }
                        }
                        val selectedScriptLabel = scriptOptions
                            .firstOrNull { it.first == (draft.scriptId ?: "") }
                            ?.second
                            ?: chooseScriptLabel
                        AidenScheduledDropdown(
                            label = stringResource(R.string.scheduled_editor_script_label),
                            value = selectedScriptLabel,
                            options = scriptOptions,
                            onSelect = { id -> draft = draft.copy(scriptId = id.takeIf { it.isNotEmpty() }) }
                        )
                        Text(
                            stringResource(R.string.scheduled_editor_script_note),
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary
                        )
                    }
                }

                AidenScheduledEditorSection(title = stringResource(R.string.scheduled_editor_section_schedule)) {
                    val cadenceLabels = AidenScheduledCadence.Kind.entries.associateWith { cadenceTitle(it) }
                    AidenScheduledDropdown(
                        label = stringResource(R.string.scheduled_editor_repeat_label),
                        value = cadenceLabels.getValue(draft.cadence.kind),
                        options = AidenScheduledCadence.Kind.entries.map { it.name to cadenceLabels.getValue(it) },
                        onSelect = { id ->
                            val kind = AidenScheduledCadence.Kind.valueOf(id)
                            val nextCadence = if (kind == AidenScheduledCadence.Kind.CUSTOM) {
                                draft.cadence.copy(kind = kind, customCron = draft.schedule)
                            } else {
                                draft.cadence.copy(kind = kind)
                            }
                            draft = draft.copy(cadence = nextCadence)
                            if (kind == AidenScheduledCadence.Kind.CUSTOM) advancedExpanded = true
                        }
                    )
                    when (draft.cadence.kind) {
                        AidenScheduledCadence.Kind.MINUTES -> AidenScheduledStepper(
                            label = pluralStringResource(
                                R.plurals.scheduled_editor_every_minutes,
                                draft.cadence.intervalMinutes,
                                draft.cadence.intervalMinutes
                            ),
                            value = draft.cadence.intervalMinutes,
                            range = 2..59,
                            format = { it.toString() },
                            onChange = { draft = draft.copy(cadence = draft.cadence.copy(intervalMinutes = it)) }
                        )
                        AidenScheduledCadence.Kind.HOURLY -> {
                            val startLabel = stringResource(R.string.scheduled_editor_minute_start)
                            val mid15Label = stringResource(R.string.scheduled_editor_minute_15)
                            val mid30Label = stringResource(R.string.scheduled_editor_minute_30)
                            val mid45Label = stringResource(R.string.scheduled_editor_minute_45)
                            val atLabel = stringResource(R.string.scheduled_editor_minute_at, draft.cadence.minute)
                            val hourlyOptions = mutableListOf(
                                0 to startLabel,
                                15 to mid15Label,
                                30 to mid30Label,
                                45 to mid45Label
                            )
                            if (draft.cadence.minute !in setOf(0, 15, 30, 45)) {
                                hourlyOptions += draft.cadence.minute to atLabel
                            }
                            AidenScheduledDropdown(
                                label = stringResource(R.string.scheduled_editor_minute_label),
                                value = hourlyOptions.firstOrNull { it.first == draft.cadence.minute }?.second ?: startLabel,
                                options = hourlyOptions.map { it.first.toString() to it.second },
                                onSelect = { id ->
                                    id.toIntOrNull()?.let { minute ->
                                        draft = draft.copy(cadence = draft.cadence.copy(minute = minute.coerceIn(0, 59)))
                                    }
                                }
                            )
                        }
                        AidenScheduledCadence.Kind.DAILY, AidenScheduledCadence.Kind.WEEKDAYS -> {
                            AidenScheduledTimeSelector(
                                cadence = draft.cadence,
                                onChange = { draft = draft.copy(cadence = it) }
                            )
                        }
                        AidenScheduledCadence.Kind.WEEKLY -> {
                            val weekdayOptions = (0..6).map { day -> day.toString() to aidenWeekdayTitle(day) }
                            AidenScheduledDropdown(
                                label = stringResource(R.string.scheduled_editor_weekday_label),
                                value = weekdayOptions
                                    .firstOrNull { it.first == draft.cadence.weekday.coerceIn(0, 6).toString() }
                                    ?.second
                                    ?: weekdayOptions.first().second,
                                options = weekdayOptions,
                                onSelect = { id ->
                                    id.toIntOrNull()?.let { day ->
                                        draft = draft.copy(cadence = draft.cadence.copy(weekday = day.coerceIn(0, 6)))
                                    }
                                }
                            )
                            AidenScheduledTimeSelector(
                                cadence = draft.cadence,
                                onChange = { draft = draft.copy(cadence = it) }
                            )
                        }
                        AidenScheduledCadence.Kind.MONTHLY -> {
                            AidenScheduledStepper(
                                label = stringResource(
                                    R.string.scheduled_editor_day_of_month,
                                    draft.cadence.dayOfMonth
                                ),
                                value = draft.cadence.dayOfMonth,
                                range = 1..31,
                                format = { it.toString() },
                                onChange = { draft = draft.copy(cadence = draft.cadence.copy(dayOfMonth = it)) }
                            )
                            AidenScheduledTimeSelector(
                                cadence = draft.cadence,
                                onChange = { draft = draft.copy(cadence = it) }
                            )
                        }
                        AidenScheduledCadence.Kind.CUSTOM -> Unit
                    }

                    TextField(
                        value = draft.timezone,
                        onValueChange = { draft = draft.copy(timezone = it.take(120)) },
                        label = { Text(stringResource(R.string.scheduled_editor_timezone_label)) },
                        placeholder = { Text(stringResource(R.string.scheduled_editor_timezone_placeholder)) },
                        singleLine = true,
                        colors = aidenTextFieldColors(),
                        shape = MaterialTheme.shapes.large,
                        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false),
                        modifier = Modifier.fillMaxWidth()
                    )

                    Surface(
                        onClick = { advancedExpanded = !advancedExpanded },
                        color = MaterialTheme.colorScheme.surfaceContainerHigh,
                        shape = MaterialTheme.shapes.large,
                        modifier = Modifier.fillMaxWidth().heightIn(min = AidenUi.MinimumTouchTarget)
                    ) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = AidenUi.MinimumTouchTarget)
                                .padding(horizontal = 14.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Text(
                                stringResource(R.string.scheduled_editor_advanced_schedule),
                                style = MaterialTheme.typography.bodyMedium,
                                color = palette.foreground,
                                modifier = Modifier.weight(1f)
                            )
                            Icon(
                                if (advancedExpanded) Icons.Default.ExpandLess else Icons.Default.ExpandMore,
                                contentDescription = null,
                                tint = palette.secondary
                            )
                        }
                    }
                    AnimatedVisibility(
                        visible = advancedExpanded,
                        enter = fadeIn(AidenMotion.short(reduceMotion)),
                        exit = fadeOut(AidenMotion.short(reduceMotion))
                    ) {
                        val cronValue = if (draft.cadence.kind == AidenScheduledCadence.Kind.CUSTOM) {
                            draft.cadence.customCron
                        } else {
                            draft.schedule
                        }
                        TextField(
                            value = cronValue,
                            onValueChange = { value ->
                                draft = draft.copy(
                                    cadence = draft.cadence.copy(
                                        kind = AidenScheduledCadence.Kind.CUSTOM,
                                        customCron = value.take(500)
                                    )
                                )
                            },
                            label = { Text(stringResource(R.string.scheduled_editor_cron_label)) },
                            placeholder = { Text(stringResource(R.string.scheduled_editor_cron_placeholder)) },
                            singleLine = true,
                            textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
                            colors = aidenTextFieldColors(),
                            shape = MaterialTheme.shapes.large,
                            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false),
                            modifier = Modifier.fillMaxWidth()
                        )
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.Top
                    ) {
                        Text(
                            stringResource(R.string.scheduled_editor_summary_label),
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary,
                            modifier = Modifier.width(76.dp)
                        )
                        Text(
                            AidenScheduledTaskPresentation.cadence(draft.schedule),
                            style = MaterialTheme.typography.bodyMedium,
                            color = palette.foreground,
                            modifier = Modifier.weight(1f)
                        )
                    }

                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(
                            stringResource(R.string.scheduled_editor_next_runs_title),
                            style = MaterialTheme.typography.labelMedium,
                            color = palette.secondary
                        )
                        Surface(
                            color = MaterialTheme.colorScheme.surfaceContainerLow,
                            shape = MaterialTheme.shapes.medium,
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Column(
                                modifier = Modifier.fillMaxWidth().padding(12.dp),
                                verticalArrangement = Arrangement.spacedBy(8.dp)
                            ) {
                                if (previewRuns.isEmpty()) {
                                    Text(
                                        stringResource(R.string.scheduled_editor_next_runs_empty),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = palette.secondary
                                    )
                                } else {
                                    previewRuns.forEach { instant ->
                                        Row(verticalAlignment = Alignment.CenterVertically) {
                                            Box(
                                                Modifier
                                                    .size(6.dp)
                                                    .background(palette.accentFill.fill, CircleShape)
                                            )
                                            Spacer(Modifier.width(8.dp))
                                            Text(
                                                previewFormatter.withZone(previewZone).format(instant),
                                                style = MaterialTheme.typography.bodyMedium,
                                                color = palette.foreground
                                            )
                                        }
                                    }
                                    Text(
                                        stringResource(R.string.scheduled_editor_next_runs_zone, previewZone.id),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = palette.secondary
                                    )
                                }
                            }
                        }
                    }
                }

                AidenScheduledEditorSection(title = stringResource(R.string.scheduled_editor_section_context)) {
                    val workspaceChoicesForDraft = aidenWorkspaceChoicesForSchedule(
                        workspaceChoices,
                        draft.workspaceId
                    )
                    val noWorkspaceLabel = stringResource(R.string.scheduled_editor_no_workspace)
                    val unavailableWorkspaceLabel = stringResource(R.string.scheduled_editor_unavailable_workspace)
                    val workspaceOptions = buildList {
                        add("" to noWorkspaceLabel)
                        workspaceChoicesForDraft.forEach { add(it.id to it.name) }
                        val selectedId = draft.workspaceId
                        if (selectedId != null && workspaceChoicesForDraft.none { it.id == selectedId }) {
                            add(selectedId to unavailableWorkspaceLabel)
                        }
                    }
                    AidenScheduledDropdown(
                        label = stringResource(R.string.scheduled_editor_workspace_label),
                        value = workspaceOptions
                            .firstOrNull { it.first == (draft.workspaceId ?: "") }
                            ?.second
                            ?: noWorkspaceLabel,
                        options = workspaceOptions,
                        onSelect = { id ->
                            val newId = id.takeIf { it.isNotEmpty() }
                            val changed = newId != draft.workspaceId
                            val next = draft.copy()
                            next.setWorkspace(newId)
                            if (changed && next.mode == AidenScheduledTaskMode.SCRIPT) {
                                next.scriptId = null
                            }
                            draft = next
                        }
                    )

                    if (draft.mode == AidenScheduledTaskMode.LLM) {
                        val appDefaultLabel = stringResource(R.string.scheduled_editor_app_default)
                        val unavailableProviderLabel = stringResource(R.string.scheduled_editor_unavailable_provider)
                        val providerOptions = buildList {
                            add("" to appDefaultLabel)
                            visibleProviders.forEach { add(it.id to it.label) }
                            val selectedId = draft.providerId
                            if (selectedId != null &&
                                visibleProviders.none { it.id == selectedId } &&
                                allProviders.none { it.id == selectedId }
                            ) {
                                add(selectedId to unavailableProviderLabel)
                            }
                        }
                        val providerValue = providerOptions
                            .firstOrNull { it.first == (draft.providerId ?: "") }
                            ?.second
                            ?: appDefaultLabel
                        AidenScheduledDropdown(
                            label = stringResource(R.string.scheduled_editor_provider_label),
                            value = providerValue,
                            options = providerOptions,
                            onSelect = { id ->
                                val nextProviderId = id.takeIf { it.isNotEmpty() }
                                val provider = allProviders.firstOrNull { it.id == nextProviderId }
                                val nextModelId = when {
                                    nextProviderId == null -> null
                                    provider == null -> draft.modelId
                                    provider.visibleModels.none { it.id == draft.modelId } ->
                                        provider.visibleModels.firstOrNull()?.id
                                    else -> draft.modelId
                                }
                                draft = draft.copy(providerId = nextProviderId, modelId = nextModelId)
                            }
                        )
                        currentHiddenProvider?.let { provider ->
                            Text(
                                stringResource(R.string.scheduled_editor_current_provider, provider.label),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary
                            )
                        }
                        val unavailableModelLabel = stringResource(R.string.scheduled_editor_unavailable_model)
                        val modelOptions = buildList {
                            add("" to appDefaultLabel)
                            availableModels.forEach { add(it.id to it.label) }
                            val selectedId = draft.modelId
                            if (selectedId != null &&
                                availableModels.none { it.id == selectedId } &&
                                (selectedProvider == null || selectedProvider.models.none { it.id == selectedId })
                            ) {
                                add(selectedId to unavailableModelLabel)
                            }
                        }
                        val modelValue = modelOptions
                            .firstOrNull { it.first == (draft.modelId ?: "") }
                            ?.second
                            ?: appDefaultLabel
                        AidenScheduledDropdown(
                            label = stringResource(R.string.scheduled_editor_model_label),
                            value = modelValue,
                            options = modelOptions,
                            onSelect = { id ->
                                draft = draft.copy(modelId = id.takeIf { it.isNotEmpty() })
                            }
                        )
                        currentHiddenModel?.let { model ->
                            Text(
                                stringResource(R.string.scheduled_editor_current_model, model.label),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary
                            )
                        }
                    }
                }

                if (draft.mode == AidenScheduledTaskMode.LLM) {
                    AidenScheduledEditorSection(title = stringResource(R.string.scheduled_editor_section_connectors)) {
                        if (task?.usesLegacyInheritedMcpAccess == true) {
                            Text(
                                stringResource(R.string.scheduled_editor_connectors_legacy_note),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary
                            )
                        }
                        val availableIds = loadedMcpServers.mapTo(mutableSetOf()) { it.id }
                        loadedMcpServers.forEach { server ->
                            val selected = server.id in draft.mcpServerIds
                            val atLimit = !selected &&
                                draft.mcpServerIds.size >= AidenScheduledTaskDraft.maximumMcpServerCount
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .heightIn(min = AidenUi.MinimumTouchTarget)
                                    .toggleable(
                                        value = selected,
                                        enabled = !atLimit,
                                        role = Role.Checkbox,
                                        onValueChange = { checked ->
                                            val next = draft.copy()
                                            if (next.setMcpServer(server.id, checked)) draft = next
                                        }
                                    )
                                    .padding(vertical = 2.dp),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                Checkbox(
                                    checked = selected,
                                    onCheckedChange = null,
                                    enabled = !atLimit,
                                    colors = aidenCheckboxColors()
                                )
                                Spacer(Modifier.width(10.dp))
                                Text(
                                    server.name,
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = if (atLimit) palette.secondary else palette.foreground,
                                    modifier = Modifier.weight(1f)
                                )
                            }
                        }
                        val unavailableIds = draft.mcpServerIds
                            .filterNot { it in availableIds }
                            .sorted()
                        unavailableIds.forEach { serverId ->
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .heightIn(min = AidenUi.MinimumTouchTarget)
                                    .toggleable(
                                        value = true,
                                        enabled = true,
                                        role = Role.Checkbox,
                                        onValueChange = { checked ->
                                            if (!checked) {
                                                val next = draft.copy()
                                                if (next.setMcpServer(serverId, false)) draft = next
                                            }
                                        }
                                    )
                                    .padding(vertical = 2.dp),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                Checkbox(
                                    checked = true,
                                    onCheckedChange = null,
                                    colors = aidenCheckboxColors()
                                )
                                Spacer(Modifier.width(10.dp))
                                Column(Modifier.weight(1f)) {
                                    Text(
                                        stringResource(R.string.scheduled_editor_unavailable_connection),
                                        style = MaterialTheme.typography.bodyMedium,
                                        color = palette.foreground
                                    )
                                    Text(
                                        serverId,
                                        style = MaterialTheme.typography.bodySmall,
                                        color = palette.secondary
                                    )
                                }
                            }
                        }
                        if (loadedMcpServers.isEmpty()) {
                            Text(
                                stringResource(R.string.scheduled_editor_connectors_empty_note),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary
                            )
                        }
                        Text(
                            stringResource(R.string.scheduled_editor_connectors_privacy_note),
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary
                        )
                    }
                }

                AidenScheduledEditorSection(title = stringResource(R.string.scheduled_editor_section_access)) {
                    Text(
                        stringResource(R.string.scheduled_editor_permission_label),
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.secondary
                    )
                    val permissionLabels = mapOf(
                        AidenScheduledTaskPermission.READ_ONLY to stringResource(R.string.scheduled_editor_permission_read_only),
                        AidenScheduledTaskPermission.FULL to stringResource(R.string.scheduled_editor_permission_full)
                    )
                    AidenSegmentedPillRow(
                        options = listOf(AidenScheduledTaskPermission.READ_ONLY, AidenScheduledTaskPermission.FULL),
                        selected = draft.permission,
                        onSelect = { permission ->
                            val next = draft.copy()
                            next.applyPermission(permission)
                            draft = next
                        },
                        label = { permissionLabels.getValue(it) },
                        enabled = draft.mode != AidenScheduledTaskMode.SCRIPT
                    )
                    AidenScheduledSwitchRow(
                        label = stringResource(R.string.scheduled_editor_notify_label),
                        checked = draft.notify,
                        onCheckedChange = { draft = draft.copy(notify = it) }
                    )
                    Text(
                        stringResource(R.string.scheduled_editor_access_note),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                }

                AidenScheduledEditorErrorBanner(errorText)

                AidenPrimaryButton(
                    text = stringResource(R.string.scheduled_editor_review_action),
                    onClick = {
                        if (!isSaving && validationIssue == null) {
                            isReviewing = true
                        }
                    },
                    enabled = !isSaving && validationIssue == null,
                    leadingIcon = Icons.Default.Check,
                    modifier = Modifier.fillMaxWidth().heightIn(min = AidenUi.MinimumTouchTarget)
                )
                Spacer(Modifier.height(24.dp))
            }
        }
    }
}

@Composable
private fun AidenScheduledEditorErrorBanner(errorText: String?) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    AnimatedVisibility(
        visible = errorText != null,
        enter = fadeIn(AidenMotion.short(reduceMotion)),
        exit = fadeOut(AidenMotion.short(reduceMotion))
    ) {
        if (errorText != null) {
            Surface(
                color = palette.danger.copy(alpha = 0.12f),
                shape = MaterialTheme.shapes.medium,
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(
                    modifier = Modifier.fillMaxWidth().padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp)
                ) {
                    Text(
                        stringResource(R.string.scheduled_editor_review_title),
                        style = MaterialTheme.typography.labelLarge,
                        color = palette.dangerText
                    )
                    Text(
                        errorText,
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.dangerText
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenScheduledReviewRow(label: String, value: String) {
    val palette = AidenTheme.palette
    Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        Text(
            label,
            style = MaterialTheme.typography.bodySmall,
            color = palette.secondary,
            modifier = Modifier.width(88.dp)
        )
        Text(
            value,
            style = MaterialTheme.typography.bodyMedium,
            color = palette.foreground,
            modifier = Modifier.weight(1f)
        )
    }
}


internal fun aidenWorkspaceChoicesForSchedule(
    workspaces: List<AidenWorkspace>,
    keeping: String?
): List<AidenWorkspace> =
    workspaces
        .filter { (keeping != null && it.id == keeping) || !it.noWorkspace }
        .filter { it.permission != AidenWorkspacePermission.NONE }

@Composable
private fun AidenScheduledEditorSection(
    title: String,
    modifier: Modifier = Modifier,
    content: @Composable ColumnScope.() -> Unit
) {
    val palette = AidenTheme.palette
    Column(modifier = modifier.fillMaxWidth()) {
        Text(
            title,
            style = MaterialTheme.typography.titleSmall,
            color = palette.secondary,
            modifier = Modifier.padding(start = 4.dp, bottom = 8.dp)
        )
        Surface(
            color = palette.raised,
            shape = MaterialTheme.shapes.large,
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(
                modifier = Modifier.fillMaxWidth().padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
                content = content
            )
        }
    }
}

@Composable
private fun AidenScheduledDropdown(
    label: String,
    value: String,
    options: List<Pair<String, String>>,
    onSelect: (String) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true
) {
    val palette = AidenTheme.palette
    var expanded by remember { mutableStateOf(false) }
    Box(modifier = modifier.fillMaxWidth()) {
        Surface(
            onClick = { if (enabled) expanded = true },
            enabled = enabled,
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
            shape = MaterialTheme.shapes.large,
            modifier = Modifier.fillMaxWidth().heightIn(min = AidenUi.MinimumTouchTarget)
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .padding(horizontal = 14.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        label,
                        style = MaterialTheme.typography.labelSmall,
                        color = palette.secondary
                    )
                    Text(
                        value,
                        style = MaterialTheme.typography.bodyMedium,
                        color = if (enabled) palette.foreground else palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                Icon(
                    Icons.Default.ArrowDropDown,
                    contentDescription = null,
                    tint = palette.secondary
                )
            }
        }
        DropdownMenu(
            expanded = expanded && enabled,
            onDismissRequest = { expanded = false },
            containerColor = palette.raised
        ) {
            options.forEach { (id, title) ->
                DropdownMenuItem(
                    text = { Text(title, color = palette.foreground) },
                    onClick = {
                        expanded = false
                        onSelect(id)
                    },
                    modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                )
            }
        }
    }
}

@Composable
private fun AidenScheduledStepper(
    label: String,
    value: Int,
    range: IntRange,
    onChange: (Int) -> Unit,
    step: Int = 1,
    format: (Int) -> String
) {
    val palette = AidenTheme.palette
    Row(
        modifier = Modifier.fillMaxWidth().heightIn(min = AidenUi.MinimumTouchTarget),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            label,
            style = MaterialTheme.typography.bodyMedium,
            color = palette.foreground,
            modifier = Modifier.weight(1f)
        )
        IconButton(
            onClick = { onChange((value - step).coerceIn(range)) },
            enabled = value - step >= range.first
        ) {
            Icon(
                Icons.Default.Remove,
                contentDescription = stringResource(R.string.scheduled_editor_decrease_cd, label),
                tint = palette.secondary
            )
        }
        Text(
            format(value),
            style = MaterialTheme.typography.bodyLarge,
            color = palette.foreground,
            textAlign = TextAlign.Center,
            modifier = Modifier.widthIn(min = 64.dp)
        )
        IconButton(
            onClick = { onChange((value + step).coerceIn(range)) },
            enabled = value + step <= range.last
        ) {
            Icon(
                Icons.Default.Add,
                contentDescription = stringResource(R.string.scheduled_editor_increase_cd, label),
                tint = palette.secondary
            )
        }
    }
}

@Composable
private fun AidenScheduledTimeSelector(
    cadence: AidenScheduledCadence,
    onChange: (AidenScheduledCadence) -> Unit
) {
    val palette = AidenTheme.palette
    val context = LocalContext.current
    val locale = LocalConfiguration.current.locales[0]
    val is24Hour = DateFormat.is24HourFormat(context)
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            stringResource(R.string.scheduled_editor_time_label),
            style = MaterialTheme.typography.bodyMedium,
            color = palette.foreground,
            modifier = Modifier.weight(1f)
        )
        Text(
            editorClockLabel(cadence.hour, cadence.minute, is24Hour, locale),
            style = MaterialTheme.typography.titleMedium,
            color = palette.foreground
        )
    }
    AidenScheduledStepper(
        label = stringResource(R.string.scheduled_editor_hour_label),
        value = cadence.hour,
        range = 0..23,
        format = { editorHourLabel(it, is24Hour, locale) },
        onChange = { onChange(cadence.copy(hour = it)) }
    )
    AidenScheduledStepper(
        label = stringResource(R.string.scheduled_editor_minute_component),
        value = cadence.minute,
        range = 0..59,
        format = { it.toString().padStart(2, '0') },
        onChange = { onChange(cadence.copy(minute = it)) }
    )
}

@Composable
private fun AidenScheduledSwitchRow(
    label: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    enabled: Boolean = true
) {
    val palette = AidenTheme.palette
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .toggleable(
                value = checked,
                enabled = enabled,
                role = Role.Switch,
                onValueChange = onCheckedChange
            )
            .padding(vertical = 2.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            label,
            style = MaterialTheme.typography.bodyMedium,
            color = if (enabled) palette.foreground else palette.secondary,
            modifier = Modifier.weight(1f)
        )
        Switch(
            checked = checked,
            onCheckedChange = null,
            enabled = enabled,
            colors = aidenSwitchColors()
        )
    }
}

@Composable
private fun cadenceTitle(kind: AidenScheduledCadence.Kind): String = stringResource(
    when (kind) {
        AidenScheduledCadence.Kind.MINUTES -> R.string.scheduled_editor_cadence_minutes
        AidenScheduledCadence.Kind.HOURLY -> R.string.scheduled_editor_cadence_hourly
        AidenScheduledCadence.Kind.DAILY -> R.string.scheduled_editor_cadence_daily
        AidenScheduledCadence.Kind.WEEKDAYS -> R.string.scheduled_editor_cadence_weekdays
        AidenScheduledCadence.Kind.WEEKLY -> R.string.scheduled_editor_cadence_weekly
        AidenScheduledCadence.Kind.MONTHLY -> R.string.scheduled_editor_cadence_monthly
        AidenScheduledCadence.Kind.CUSTOM -> R.string.scheduled_editor_cadence_custom
    }
)

@Composable
private fun aidenWeekdayTitle(day: Int): String = stringResource(
    when (day) {
        0 -> R.string.scheduled_editor_weekday_sunday
        1 -> R.string.scheduled_editor_weekday_monday
        2 -> R.string.scheduled_editor_weekday_tuesday
        3 -> R.string.scheduled_editor_weekday_wednesday
        4 -> R.string.scheduled_editor_weekday_thursday
        5 -> R.string.scheduled_editor_weekday_friday
        else -> R.string.scheduled_editor_weekday_saturday
    }
)

@StringRes
private fun AidenScheduledTaskDraftIssue.labelRes(): Int = when (this) {
    AidenScheduledTaskDraftIssue.NAME_REQUIRED -> R.string.scheduled_editor_issue_name_required
    AidenScheduledTaskDraftIssue.SCHEDULE_REQUIRED -> R.string.scheduled_editor_issue_schedule_required
    AidenScheduledTaskDraftIssue.TIMEZONE_REQUIRED -> R.string.scheduled_editor_issue_timezone_required
    AidenScheduledTaskDraftIssue.MCP_INVENTORY_REQUIRED -> R.string.scheduled_editor_issue_mcp_inventory_required
    AidenScheduledTaskDraftIssue.PROMPT_REQUIRED -> R.string.scheduled_editor_issue_prompt_required
    AidenScheduledTaskDraftIssue.TOO_MANY_CONNECTORS -> R.string.scheduled_editor_issue_too_many_connectors
    AidenScheduledTaskDraftIssue.CONNECTORS_REQUIRE_FULL -> R.string.scheduled_editor_issue_connectors_require_full
    AidenScheduledTaskDraftIssue.CONNECTORS_REQUIRE_NO_WORKSPACE -> R.string.scheduled_editor_issue_connectors_require_no_workspace
    AidenScheduledTaskDraftIssue.SCRIPT_REQUIRED -> R.string.scheduled_editor_issue_script_required
    AidenScheduledTaskDraftIssue.SCRIPT_REQUIRES_FULL -> R.string.scheduled_editor_issue_script_requires_full
    AidenScheduledTaskDraftIssue.CONNECTOR_SCOPE_REFRESH -> R.string.scheduled_editor_issue_connector_scope_refresh
    AidenScheduledTaskDraftIssue.UNAVAILABLE_CONNECTORS -> R.string.scheduled_editor_issue_unavailable_connectors
}

private fun editorClockLabel(hour: Int, minute: Int, is24Hour: Boolean, locale: Locale): String {
    val time = LocalTime.of(hour.coerceIn(0, 23), minute.coerceIn(0, 59))
    val pattern = if (is24Hour) "HH:mm" else "h:mm a"
    return DateTimeFormatter.ofPattern(pattern, locale).format(time)
}

private fun editorHourLabel(hour: Int, is24Hour: Boolean, locale: Locale): String {
    val normalized = hour.coerceIn(0, 23)
    if (is24Hour) return normalized.toString().padStart(2, '0')
    val time = LocalTime.of(normalized, 0)
    return DateTimeFormatter.ofPattern("h a", locale).format(time)
}

/** Localized medium date + short time; honors Android's 24-hour setting over locale defaults. */
internal fun aidenPreviewDateTimeFormatter(locale: Locale, is24Hour: Boolean): DateTimeFormatter {
    val pattern = DateTimeFormatterBuilder.getLocalizedDateTimePattern(
        FormatStyle.MEDIUM,
        FormatStyle.SHORT,
        IsoChronology.INSTANCE,
        locale
    )
    val adjusted = aidenAdjustHourCyclePattern(pattern, is24Hour)
    return if (adjusted == pattern) {
        DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT).withLocale(locale)
    } else {
        DateTimeFormatter.ofPattern(adjusted, locale)
    }
}

internal fun aidenAdjustHourCyclePattern(pattern: String, is24Hour: Boolean): String {
    val out = StringBuilder()
    var hasAmPm = false
    var originalUses24Hour = false
    var quoted = false
    var index = 0
    while (index < pattern.length) {
        val ch = pattern[index]
        if (ch == '\'') {
            if (index + 1 < pattern.length && pattern[index + 1] == '\'') {
                out.append("''")
                index += 2
                continue
            }
            quoted = !quoted
            out.append(ch)
            index += 1
            continue
        }
        if (!quoted) {
            when (ch) {
                'a' -> {
                    hasAmPm = true
                    if (!is24Hour) out.append(ch)
                }
                'h', 'K' -> out.append(if (is24Hour) (if (ch == 'h') 'H' else 'k') else ch)
                'H', 'k' -> {
                    originalUses24Hour = true
                    out.append(if (is24Hour) ch else (if (ch == 'H') 'h' else 'K'))
                }
                else -> out.append(ch)
            }
        } else {
            out.append(ch)
        }
        index += 1
    }
    var adjusted = out.toString()
    if (!is24Hour && !hasAmPm && originalUses24Hour) {
        adjusted += " a"
    }
    adjusted = adjusted.replace(Regex("\\s+"), " ").trim()
    adjusted = adjusted.replace(Regex("^[,;\\s]+"), "").replace(Regex("[,;\\s]+$"), "")
    return adjusted
}
