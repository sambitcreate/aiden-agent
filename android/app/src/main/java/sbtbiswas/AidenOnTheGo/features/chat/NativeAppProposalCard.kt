package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.models.*

private fun defaultProposalOutcomeLabel(status: String): String = when (status) {
    "approved" -> "Applied."
    "declined" -> "Declined."
    "cancelled" -> "Cancelled."
    "failed" -> "Failed."
    else -> "Updated."
}

@Composable
internal fun NativeAppProposalCard(
    proposal: AidenAppProposalRef,
    available: Boolean,
    canRespond: Boolean = true,
    palette: AidenPalette,
    cache: AidenAppProposalCache,
    load: suspend (AidenAppProposalRef) -> AidenAppProposalView,
    respond: suspend (AidenAppProposalRef, AidenAppProposalDecision) -> AidenAppProposalView
) {
    val view by remember(cache, proposal.id) {
        cache.views.map { it[proposal.id] }.distinctUntilChanged()
    }.collectAsState(initial = cache.views.value[proposal.id])

    var selectedScopeId by remember(proposal.id) { mutableStateOf<String?>(null) }
    val secretValues = remember(proposal.id) { mutableStateMapOf<String, String>() }
    var busy by remember(proposal.id) { mutableStateOf(false) }
    var errorMessage by remember(proposal.id) { mutableStateOf("") }
    val scope = rememberCoroutineScope()

    val activeScope = remember(view, selectedScopeId) {
        val options = view?.scopeOptions.orEmpty()
        options.firstOrNull { it.id == selectedScopeId }
            ?: options.firstOrNull { it.id == view?.defaultScopeId }
            ?: options.firstOrNull()
    }

    LaunchedEffect(proposal.id, available) {
        errorMessage = ""
        if (available) {
            try {
                load(proposal)
            } catch (error: Exception) {
                if (error is CancellationException) throw error
                errorMessage = "Could not load proposal."
            }
        } else {
            secretValues.clear()
            cache.remove(proposal)
        }
    }

    LaunchedEffect(view?.status) {
        if (view?.status != null && view?.status != "pending") {
            secretValues.clear()
        }
    }

    DisposableEffect(proposal.id) {
        onDispose {
            secretValues.clear()
            cache.remove(proposal)
        }
    }

    suspend fun submit(decision: String, current: AidenAppProposalView) {
        if (busy || !available || !canRespond) return
        busy = true
        errorMessage = ""
        val secrets = if (decision == "approve") {
            secretValues.filterValues { it.isNotEmpty() }.takeIf { it.isNotEmpty() }
        } else null
        try {
            respond(
                proposal,
                AidenAppProposalDecision(
                    decision = decision,
                    digest = activeScope?.digest ?: current.digest,
                    scopeId = activeScope?.id,
                    secrets = secrets
                )
            )
            secretValues.clear()
        } catch (error: Exception) {
            if (error is CancellationException) throw error
            secretValues.clear()
            errorMessage = error.message ?: "Could not apply proposal."
        } finally {
            busy = false
        }
    }

    Surface(
        color = palette.raised,
        shape = RoundedCornerShape(16.dp),
        modifier = Modifier.fillMaxWidth().padding(vertical = 6.dp)
    ) {
        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            val currentView = view
            if (currentView != null) {
                if (currentView.status != "pending") {
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(currentView.title, style = MaterialTheme.typography.titleSmall, color = palette.foreground)
                        Text(
                            currentView.outcomeMessage ?: defaultProposalOutcomeLabel(currentView.status),
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary
                        )
                    }
                } else {
                    Text(currentView.title, style = MaterialTheme.typography.titleSmall, color = palette.foreground)
                    Text(currentView.summary, style = MaterialTheme.typography.bodySmall, color = palette.secondary)

                    if (!currentView.warnings.isNullOrEmpty()) {
                        Surface(color = palette.canvas, shape = RoundedCornerShape(10.dp)) {
                            Column(Modifier.fillMaxWidth().padding(8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                currentView.warnings.forEach { warning ->
                                    Text(warning, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                                }
                            }
                        }
                    }

                    if (currentView.details.isNotEmpty()) {
                        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            currentView.details.forEach { row ->
                                if (row.multiline == true) {
                                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                        Text(row.label, style = MaterialTheme.typography.labelSmall, color = palette.secondary)
                                        Surface(color = palette.canvas, shape = RoundedCornerShape(8.dp)) {
                                            Box(Modifier.fillMaxWidth().heightIn(max = 140.dp).verticalScroll(rememberScrollState()).padding(8.dp)) {
                                                Text(
                                                    row.value,
                                                    style = MaterialTheme.typography.bodySmall.copy(
                                                        fontFamily = if (row.monospace == true) FontFamily.Monospace else FontFamily.Default
                                                    ),
                                                    color = palette.foreground
                                                )
                                            }
                                        }
                                    }
                                } else {
                                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                                        Text(row.label, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                                        Spacer(Modifier.width(8.dp))
                                        Text(
                                            row.value,
                                            style = MaterialTheme.typography.bodySmall.copy(
                                                fontFamily = if (row.monospace == true) FontFamily.Monospace else FontFamily.Default
                                            ),
                                            color = palette.foreground,
                                            textAlign = TextAlign.End,
                                            modifier = Modifier.weight(1f, fill = false)
                                        )
                                    }
                                }
                            }
                        }
                    }

                    if (!canRespond) {
                        Text("This device can view proposals only.", style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                    } else if (currentView.remoteSupported != true) {
                        Text("Finish on your computer.", style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                        TextButton(onClick = { scope.launch { submit("decline", currentView) } }, enabled = !busy && available) {
                            Text("Decline")
                        }
                    } else {
                        val options = currentView.scopeOptions.orEmpty()
                        if (options.isNotEmpty()) {
                            var expanded by remember(currentView.id) { mutableStateOf(false) }
                            Box {
                                OutlinedButton(onClick = { expanded = true }, enabled = !busy) {
                                    Text(activeScope?.label ?: options.first().label)
                                }
                                DropdownMenu(expanded = expanded && !busy, onDismissRequest = { expanded = false }) {
                                    options.forEach { option ->
                                        DropdownMenuItem(
                                            text = { Text(option.label) },
                                            onClick = {
                                                selectedScopeId = option.id
                                                expanded = false
                                            }
                                        )
                                    }
                                }
                            }
                            activeScope?.description?.takeIf { it.isNotEmpty() }?.let { desc ->
                                Text(desc, style = MaterialTheme.typography.labelSmall, color = palette.secondary)
                            }
                        }

                        currentView.secretFields.orEmpty().forEach { field ->
                            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                OutlinedTextField(
                                    value = secretValues[field.key] ?: "",
                                    onValueChange = { secretValues[field.key] = it },
                                    label = { Text(field.label) },
                                    placeholder = field.placeholder?.let { ph -> { Text(ph) } },
                                    visualTransformation = PasswordVisualTransformation(),
                                    keyboardOptions = KeyboardOptions(
                                        keyboardType = KeyboardType.Password,
                                        autoCorrectEnabled = false
                                    ),
                                    singleLine = true,
                                    enabled = !busy,
                                    modifier = Modifier.fillMaxWidth()
                                )
                                field.description?.takeIf { it.isNotEmpty() }?.let { desc ->
                                    Text(desc, style = MaterialTheme.typography.labelSmall, color = palette.secondary)
                                }
                            }
                        }

                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Button(
                                onClick = { scope.launch { submit("approve", currentView) } },
                                enabled = !busy && available
                            ) {
                                Text(currentView.approveLabel ?: "Approve")
                            }
                            TextButton(
                                onClick = { scope.launch { submit("decline", currentView) } },
                                enabled = !busy && available
                            ) {
                                Text("Decline")
                            }
                        }
                    }
                }
            } else {
                Text(proposal.title, style = MaterialTheme.typography.titleSmall, color = palette.foreground)
                Text(if (available) proposal.summary else proposal.fallback, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
            }

            if (errorMessage.isNotEmpty()) {
                Text(errorMessage, style = MaterialTheme.typography.bodySmall, color = palette.danger)
            }
        }
    }
}
