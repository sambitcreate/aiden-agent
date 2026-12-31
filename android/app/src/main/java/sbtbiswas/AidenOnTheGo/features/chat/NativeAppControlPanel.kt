package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAnimatedDialog
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenModalDismiss
import java.util.UUID

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun NativeAppControlPanel(
    panel: AidenAppControlPanel,
    available: Boolean,
    palette: AidenPalette,
    cache: AidenAppControlCache,
    load: suspend (AidenAppControlPanel) -> AidenAppControlSnapshot,
    apply: suspend (AidenAppControlPanel, AidenAppControlOperation) -> AidenAppControlReceipt
) {
    val resources = LocalResources.current
    val snapshots by cache.snapshots.collectAsState()
    val snapshot = snapshots[panel.id]
    var pending by remember(panel.id) { mutableStateOf(false) }
    var status by remember(panel.id) { mutableStateOf("") }
    var confirmation by remember(panel.id) { mutableStateOf<AidenAppControlOperation?>(null) }
    var retry by remember(panel.id) { mutableStateOf<AidenAppControlOperation?>(null) }
    val scope = rememberCoroutineScope()
    suspend fun refresh() {
        try {
            load(panel)
        } catch (error: Exception) {
            if (error is CancellationException) throw error
            status = resources.getString(R.string.app_control_unavailable)
        }
    }
    suspend fun commit(operation: AidenAppControlOperation) {
        if (pending || !available) return
        pending = true
        retry = operation
        try {
            val receipt = apply(panel, operation)
            if (receipt.status == "outcome_unknown") {
                status = resources.getString(R.string.app_control_outcome_unknown)
            } else {
                retry = null
                status = receipt.warning ?: if (receipt.effective == "now") {
                    resources.getString(R.string.app_control_saved_now)
                } else {
                    resources.getString(R.string.app_control_saved_later)
                }
            }
            refresh()
        } catch (error: Exception) {
            if (error is CancellationException) throw error
            status = resources.getString(R.string.app_control_commit_failed)
        } finally {
            pending = false
        }
    }
    fun propose(row: AidenAppControlRow, value: JsonPrimitive) {
        if (!pending && available && row.disabledReason == null && value != row.value) {
            confirmation = AidenAppControlOperation(row.id, value, row.revision, UUID.randomUUID().toString())
        }
    }
    LaunchedEffect(panel.id, available) {
        confirmation = null
        if (available) refresh() else cache.remove(panel)
    }
    DisposableEffect(panel.id) { onDispose { cache.remove(panel) } }
    Surface(
        color = palette.raised,
        shape = RoundedCornerShape(16.dp),
        modifier = Modifier.fillMaxWidth().padding(vertical = 6.dp)
    ) {
        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                text = snapshot?.title ?: stringResource(R.string.app_control_default_title),
                style = MaterialTheme.typography.titleSmall,
                color = palette.foreground
            )
            Text(
                text = stringResource(R.string.app_control_host_subtitle),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary
            )
            if (available && snapshot != null) {
                snapshot.rows.forEach { row ->
                    val enabled = !pending && row.disabledReason == null && snapshot.policy != "disabled"
                    val switchDescription = stringResource(R.string.app_control_switch_cd, row.label, row.scope)
                    Column {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                            Text(row.label, modifier = Modifier.weight(1f), color = palette.foreground)
                            if (!row.value.isString && row.value.booleanOrNull != null) {
                                Switch(
                                    modifier = Modifier.semantics { contentDescription = switchDescription },
                                    checked = row.value.boolean,
                                    onCheckedChange = { propose(row, JsonPrimitive(it)) },
                                    enabled = enabled
                                )
                            } else {
                                var expanded by remember(row.id) { mutableStateOf(false) }
                                Box {
                                    TextButton(onClick = { expanded = true }, enabled = enabled) {
                                        Text(row.value.content)
                                    }
                                    DropdownMenu(
                                        expanded = expanded && enabled,
                                        onDismissRequest = { expanded = false }
                                    ) {
                                        row.options.orEmpty().forEach { option ->
                                            DropdownMenuItem(
                                                text = { Text(option.label) },
                                                onClick = {
                                                    expanded = false
                                                    propose(row, JsonPrimitive(option.value))
                                                }
                                            )
                                        }
                                    }
                                }
                            }
                        }
                        Text(row.description, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                        Text(row.scope, style = MaterialTheme.typography.labelSmall, color = palette.secondary)
                        row.disabledReason?.let {
                            Text(it, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                        }
                    }
                }
            } else {
                Text(panel.fallback, color = palette.secondary)
            }
            if (status.isNotEmpty()) {
                Text(status, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
            }
            Row {
                TextButton(
                    onClick = { scope.launch { refresh() } },
                    enabled = available && !pending
                ) {
                    Text(stringResource(R.string.app_control_refresh))
                }
                retry?.let { operation ->
                    TextButton(
                        onClick = { scope.launch { commit(operation) } },
                        enabled = available && !pending
                    ) {
                        Text(stringResource(R.string.app_control_check_change))
                    }
                }
            }
        }
    }
    confirmation?.let { operation ->
        AidenAnimatedDialog(onDismissRequest = { confirmation = null }) {
            val dismissModal = LocalAidenModalDismiss.current ?: { confirmation = null }
            val scopeText = snapshot?.rows?.firstOrNull { it.id == operation.control }?.scope
                ?: stringResource(R.string.app_control_paired_host)
            Surface(
                shape = AidenShape.Dialog,
                color = palette.raised,
                contentColor = palette.foreground,
                tonalElevation = 6.dp,
                shadowElevation = 8.dp,
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(
                    modifier = Modifier.padding(24.dp),
                    verticalArrangement = Arrangement.spacedBy(16.dp)
                ) {
                    Text(
                        text = stringResource(R.string.app_control_confirm_title),
                        style = MaterialTheme.typography.headlineSmall,
                        color = palette.foreground
                    )
                    Text(
                        text = scopeText,
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.secondary
                    )
                    FlowRow(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        AidenDialogDismissButton(
                            text = stringResource(R.string.action_cancel),
                            onClick = dismissModal
                        )
                        AidenDialogConfirmButton(
                            text = stringResource(R.string.app_control_apply_change),
                            onClick = {
                                confirmation = null
                                scope.launch { commit(operation) }
                            }
                        )
                    }
                }
            }
        }
    }
}
