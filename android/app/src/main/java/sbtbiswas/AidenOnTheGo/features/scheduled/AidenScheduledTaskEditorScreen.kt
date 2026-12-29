package sbtbiswas.AidenOnTheGo.features.scheduled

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
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Edit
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
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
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
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenScheduledBot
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
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import java.util.TimeZone

private enum class AidenScriptSlot {
    PRE,
    POST
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenScheduledTaskEditorScreen(
    task: AidenScheduledTask?,
    transport: AidenScheduledTaskMutationTransport?,
    onDismiss: () -> Unit,
    onSaved: (AidenScheduledTask) -> Unit,
    modifier: Modifier = Modifier,
    workspaceChoices: List<AidenWorkspace> = emptyList(),
    botChoices: List<AidenScheduledBot> = emptyList(),
    scripts: List<AidenScheduledScript> = emptyList(),
    mcpServers: List<AidenScheduledMcpServer> = emptyList(),
    hasCurrentMcpInventory: Boolean = false,
    canWrite: Boolean = true,
    defaultTimezone: String = TimeZone.getDefault().id,
    initialDraft: AidenScheduledTaskDraft? = null
) {
    val palette = AidenTheme.palette
    val resources = LocalResources.current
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
    var draft by remember(task?.id, task?.revision) { mutableStateOf(resolvedInitialDraft) }
    var advancedExpanded by remember(task?.id, task?.revision) {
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
    var editingScriptSlot by remember { mutableStateOf<AidenScriptSlot?>(null) }
    var editingScriptText by remember { mutableStateOf("") }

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

    val currentMcpServers = if (mcpInventoryKnown) loadedMcpServers else null
    val controller = remember(
        task?.id,
        task?.revision,
        transport,
        mcpInventoryKnown,
        loadedMcpServers,
        canWrite
    ) {
        AidenScheduledTaskEditorController(
            transport = transport,
            replacing = task,
            currentMcpServers = currentMcpServers,
            canWrite = canWrite,
            fallbackErrorMessage = fallbackErrorMessage,
            unavailableMessage = connectToSaveMessage,
            writeRequiredMessage = writeRequiredMessage,
            alreadySavingMessage = alreadySavingMessage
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
    val previewFormatter = remember {
        DateTimeFormatter.ofPattern("EEE, MMM d 'at' h:mm a", Locale.getDefault())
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

    BackHandler {
        if (!isSaving) onDismiss()
    }

    Scaffold(
        modifier = modifier,
        containerColor = palette.canvas,
        topBar = {
            TopAppBar(
                title = {
                    Text(
                        stringResource(
                            if (task == null) R.string.scheduled_editor_new_title else R.string.scheduled_editor_edit_title
                        ),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                },
                navigationIcon = {
                    IconButton(onClick = { if (!isSaving) onDismiss() }) {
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
        } else {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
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

                    val noBotLabel = stringResource(R.string.scheduled_editor_no_bot)
                    val unavailableBotLabel = stringResource(R.string.scheduled_editor_unavailable_bot)
                    val botOptions = buildList {
                        add("" to noBotLabel)
                        botChoices.forEach { add(it.id to it.name) }
                        val selectedId = draft.botId
                        if (selectedId != null && botChoices.none { it.id == selectedId }) {
                            add(selectedId to unavailableBotLabel)
                        }
                    }
                    AidenScheduledDropdown(
                        label = stringResource(R.string.scheduled_editor_bot_label),
                        value = botOptions
                            .firstOrNull { it.first == (draft.botId ?: "") }
                            ?.second
                            ?: noBotLabel,
                        options = botOptions,
                        onSelect = { id -> draft = draft.copy(botId = id.takeIf { it.isNotEmpty() }) }
                    )
                }

                AidenScheduledEditorSection(title = stringResource(R.string.scheduled_editor_section_scripts)) {
                    val preTitle = stringResource(R.string.scheduled_editor_pre_script_title)
                    val postTitle = stringResource(R.string.scheduled_editor_post_script_title)
                    AidenScheduledScriptSlot(
                        title = preTitle,
                        script = draft.preScript,
                        addLabel = stringResource(R.string.scheduled_editor_script_add_pre),
                        onAdd = {
                            editingScriptText = ""
                            editingScriptSlot = AidenScriptSlot.PRE
                        },
                        onEdit = {
                            editingScriptText = draft.preScript.orEmpty()
                            editingScriptSlot = AidenScriptSlot.PRE
                        },
                        onRemove = { draft = draft.copy(preScript = null) }
                    )
                    AidenScheduledScriptSlot(
                        title = postTitle,
                        script = draft.postScript,
                        addLabel = stringResource(R.string.scheduled_editor_script_add_post),
                        onAdd = {
                            editingScriptText = ""
                            editingScriptSlot = AidenScriptSlot.POST
                        },
                        onEdit = {
                            editingScriptText = draft.postScript.orEmpty()
                            editingScriptSlot = AidenScriptSlot.POST
                        },
                        onRemove = { draft = draft.copy(postScript = null) }
                    )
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
                    AidenScheduledSwitchRow(
                        label = stringResource(R.string.scheduled_editor_enabled_label),
                        checked = draft.enabled,
                        onCheckedChange = { draft = draft.copy(enabled = it) }
                    )
                    Text(
                        stringResource(R.string.scheduled_editor_access_note),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                }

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

                AidenPrimaryButton(
                    text = if (isSaving) {
                        stringResource(R.string.scheduled_editor_saving)
                    } else {
                        stringResource(R.string.action_save)
                    },
                    onClick = ::submit,
                    enabled = !isSaving && validationIssue == null,
                    leadingIcon = Icons.Default.Check,
                    modifier = Modifier.fillMaxWidth().heightIn(min = AidenUi.MinimumTouchTarget)
                )
                Spacer(Modifier.height(24.dp))
            }
        }
    }

    val activeScriptSlot = editingScriptSlot
    if (activeScriptSlot != null) {
        val slotTitle = stringResource(
            if (activeScriptSlot == AidenScriptSlot.PRE) {
                R.string.scheduled_editor_pre_script_title
            } else {
                R.string.scheduled_editor_post_script_title
            }
        )
        AlertDialog(
            onDismissRequest = { editingScriptSlot = null },
            title = { Text(stringResource(R.string.scheduled_editor_script_dialog_title, slotTitle)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(
                        stringResource(R.string.scheduled_editor_script_dialog_label),
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.secondary
                    )
                    TextField(
                        value = editingScriptText,
                        onValueChange = { editingScriptText = it.take(32_768) },
                        placeholder = { Text(stringResource(R.string.scheduled_editor_script_dialog_placeholder)) },
                        minLines = 4,
                        maxLines = 10,
                        textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
                        colors = aidenTextFieldColors(),
                        shape = MaterialTheme.shapes.large,
                        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false),
                        modifier = Modifier.fillMaxWidth()
                    )
                }
            },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.scheduled_editor_script_dialog_save),
                    onClick = {
                        val value = editingScriptText.trim().takeIf { it.isNotEmpty() }
                        val next = draft.copy()
                        if (activeScriptSlot == AidenScriptSlot.PRE) {
                            next.preScript = value
                        } else {
                            next.postScript = value
                        }
                        draft = next
                        editingScriptSlot = null
                    }
                )
            },
            dismissButton = { AidenDialogDismissButton(onClick = { editingScriptSlot = null }) },
            shape = AidenShape.Dialog,
            containerColor = palette.raised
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
            editorClockLabel(cadence.hour, cadence.minute),
            style = MaterialTheme.typography.titleMedium,
            color = palette.foreground
        )
    }
    AidenScheduledStepper(
        label = stringResource(R.string.scheduled_editor_hour_label),
        value = cadence.hour,
        range = 0..23,
        format = { editorHourLabel(it) },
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
private fun AidenScheduledScriptSlot(
    title: String,
    script: String?,
    addLabel: String,
    onAdd: () -> Unit,
    onEdit: () -> Unit,
    onRemove: () -> Unit
) {
    val palette = AidenTheme.palette
    if (script == null) {
        AidenTonalButton(
            text = addLabel,
            onClick = onAdd,
            leadingIcon = Icons.Default.Add,
            modifier = Modifier.fillMaxWidth().heightIn(min = AidenUi.MinimumTouchTarget)
        )
    } else {
        Surface(
            color = MaterialTheme.colorScheme.surfaceContainerLow,
            shape = MaterialTheme.shapes.medium,
            modifier = Modifier.fillMaxWidth()
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        title,
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.secondary
                    )
                    Text(
                        script.lineSequence().firstOrNull().orEmpty().ifBlank {
                            stringResource(R.string.scheduled_editor_script_none)
                        },
                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                        color = palette.foreground,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                IconButton(onClick = onEdit) {
                    Icon(
                        Icons.Default.Edit,
                        contentDescription = stringResource(R.string.scheduled_editor_script_edit_cd, title),
                        tint = palette.secondary
                    )
                }
                IconButton(onClick = onRemove) {
                    Icon(
                        Icons.Default.Delete,
                        contentDescription = stringResource(R.string.scheduled_editor_script_remove_cd, title),
                        tint = palette.danger
                    )
                }
            }
        }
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

private fun editorClockLabel(hour: Int, minute: Int): String {
    val suffix = if (hour < 12) "AM" else "PM"
    val displayHour = when (val normalized = hour % 12) {
        0 -> 12
        else -> normalized
    }
    return String.format(Locale.US, "%d:%02d %s", displayHour, minute, suffix)
}

private fun editorHourLabel(hour: Int): String {
    val suffix = if (hour < 12) "AM" else "PM"
    val displayHour = when (val normalized = hour % 12) {
        0 -> 12
        else -> normalized
    }
    return "$displayHour $suffix"
}
