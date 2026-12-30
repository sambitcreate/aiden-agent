package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenChat
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAnimatedDialog
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenModalDismiss
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenModalIsDismissing
import sbtbiswas.AidenOnTheGo.ui.theme.aidenFilledButtonColors
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors

/**
 * Title rules for `PATCH /chats/{chatId}`, shared by the chat detail title bar
 * and the chats list overflow menu. The 1,024-scalar bound is the chat title
 * limit from `AidenRemoteProtocol`'s chat projection and the host's wire contract.
 */
object AidenChatRenameValidator {
    const val MAX_TITLE_LENGTH = 1_024

    enum class Issue { BLANK, UNCHANGED, TOO_LONG }

    data class Validation(
        val cleanedTitle: String,
        val issue: Issue?
    ) {
        val isValid: Boolean get() = issue == null
        val canSave: Boolean get() = isValid
    }

    /** Trims leading/trailing whitespace, matching iOS `trimmingCharacters(in: .whitespacesAndNewlines)`. */
    fun normalizedTitle(rawTitle: String): String = rawTitle.trim()

    /** Counts Unicode scalar values, as the host's bounded string validation does. */
    fun characterCount(text: String): Int = text.codePointCount(0, text.length)

    fun validate(rawTitle: String, currentTitle: String): Validation {
        val cleaned = normalizedTitle(rawTitle)
        val issue = when {
            cleaned.isEmpty() -> Issue.BLANK
            characterCount(cleaned) > MAX_TITLE_LENGTH -> Issue.TOO_LONG
            cleaned == normalizedTitle(currentTitle) -> Issue.UNCHANGED
            else -> null
        }
        return Validation(cleanedTitle = cleaned, issue = issue)
    }

    fun canSave(rawTitle: String, currentTitle: String): Boolean = validate(rawTitle, currentTitle).isValid
}

/** Sends the renamed chat to the host. */
fun interface AidenChatRenameTransport {
    /** `PATCH /chats/{chatId}` with `If-Match: <revision>` and `{ title }`. */
    suspend fun renameChat(chatId: String, revision: String, title: String): AidenChat
}

sealed interface AidenChatRenameOutcome {
    data class Success(val chat: AidenChat) : AidenChatRenameOutcome
    data class Invalid(val issue: AidenChatRenameValidator.Issue) : AidenChatRenameOutcome
    data class Failure(val message: String) : AidenChatRenameOutcome
}

/** Validates and performs one chat rename through a [AidenChatRenameTransport]. */
class AidenChatRenameController(
    private val transport: AidenChatRenameTransport,
    private val fallbackErrorMessage: String
) {
    suspend fun rename(
        chatId: String,
        revision: String,
        currentTitle: String,
        rawTitle: String
    ): AidenChatRenameOutcome {
        val validation = AidenChatRenameValidator.validate(rawTitle, currentTitle)
        val issue = validation.issue
        if (issue != null) return AidenChatRenameOutcome.Invalid(issue)
        return try {
            AidenChatRenameOutcome.Success(transport.renameChat(chatId, revision, validation.cleanedTitle))
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            AidenChatRenameOutcome.Failure(
                error.localizedMessage?.takeIf { it.isNotBlank() } ?: fallbackErrorMessage
            )
        }
    }
}

/**
 * Reusable rename dialog for both the chat detail title bar/menu and the chats
 * list overflow menu. Trims the title, enforces the protocol bound with 48dp+
 * touch targets, disables Save while blank, unchanged, over-long or saving,
 * reports a failed PATCH in place, and plays the success haptic once the host
 * accepts the new title.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun AidenChatRenameDialog(
    currentTitle: String,
    onDismissRequest: () -> Unit,
    onRename: suspend (String) -> Unit,
    modifier: Modifier = Modifier,
    title: String = stringResource(R.string.chat_rename_title)
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val haptics = LocalAidenHaptics.current
    val focusRequester = remember { FocusRequester() }
    var draft by rememberSaveable(currentTitle) { mutableStateOf(currentTitle) }
    var isSaving by remember { mutableStateOf(false) }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val validation = AidenChatRenameValidator.validate(draft, currentTitle)
    val defaultError = stringResource(R.string.chat_rename_error_default)
    val savingDescription = stringResource(R.string.chat_rename_progress_cd)
    val validationMessage = when (validation.issue) {
        AidenChatRenameValidator.Issue.BLANK -> stringResource(R.string.chat_rename_error_empty)
        AidenChatRenameValidator.Issue.TOO_LONG -> pluralStringResource(
            R.plurals.chat_rename_error_too_long,
            AidenChatRenameValidator.MAX_TITLE_LENGTH,
            AidenChatRenameValidator.MAX_TITLE_LENGTH
        )
        AidenChatRenameValidator.Issue.UNCHANGED, null -> null
    }
    val shownError = errorMessage ?: validationMessage
    val count = AidenChatRenameValidator.characterCount(validation.cleanedTitle)
    val canSave = validation.isValid && !isSaving

    LaunchedEffect(Unit) {
        focusRequester.requestFocus()
    }

    AidenAnimatedDialog(
        onDismissRequest = { if (!isSaving) onDismissRequest() },
        properties = DialogProperties(
            dismissOnBackPress = !isSaving,
            dismissOnClickOutside = !isSaving
        )
    ) {
        val dismissModal = LocalAidenModalDismiss.current ?: onDismissRequest
        val isModalDismissing = LocalAidenModalIsDismissing.current
        var localDismissing by remember { mutableStateOf(false) }
        LaunchedEffect(isModalDismissing) {
            if (!isModalDismissing) localDismissing = false
        }
        val isDismissing = isModalDismissing || localDismissing
        fun requestClose() {
            if (isSaving || isDismissing) return
            localDismissing = true
            dismissModal()
        }
        fun submit() {
            if (!validation.isValid || isSaving || isDismissing) return
            isSaving = true
            errorMessage = null
            scope.launch {
                try {
                    onRename(validation.cleanedTitle)
                    haptics.success()
                    isSaving = false
                    localDismissing = true
                    dismissModal()
                } catch (error: CancellationException) {
                    isSaving = false
                    throw error
                } catch (error: Exception) {
                    isSaving = false
                    errorMessage = error.localizedMessage?.takeIf { it.isNotBlank() } ?: defaultError
                    haptics.error()
                }
            }
        }

        Surface(
            shape = AidenShape.Dialog,
            color = palette.raised,
            contentColor = palette.foreground,
            tonalElevation = 6.dp,
            shadowElevation = 8.dp,
            modifier = modifier.fillMaxWidth()
        ) {
            Column(
                modifier = Modifier.padding(24.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp)
            ) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.Bold,
                    color = palette.foreground
                )
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    TextField(
                        value = draft,
                        onValueChange = {
                            draft = it
                            if (errorMessage != null) errorMessage = null
                        },
                        enabled = !isSaving,
                        singleLine = true,
                        label = { Text(stringResource(R.string.chat_rename_field_label)) },
                        colors = aidenTextFieldColors(),
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                        keyboardActions = KeyboardActions(onDone = { submit() }),
                        supportingText = {
                            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                if (shownError != null) {
                                    Text(
                                        text = shownError,
                                        style = MaterialTheme.typography.bodySmall,
                                        color = palette.dangerText
                                    )
                                }
                                Text(
                                    text = stringResource(
                                        R.string.chat_rename_counter,
                                        count,
                                        AidenChatRenameValidator.MAX_TITLE_LENGTH
                                    ),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = if (validation.issue == AidenChatRenameValidator.Issue.TOO_LONG) {
                                        palette.dangerText
                                    } else {
                                        palette.secondary
                                    },
                                    textAlign = TextAlign.End,
                                    modifier = Modifier.fillMaxWidth()
                                )
                            }
                        },
                        modifier = Modifier.fillMaxWidth().focusRequester(focusRequester)
                    )
                    AnimatedVisibility(
                        visible = isSaving,
                        enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)) + expandVertically(AidenMotion.short(reduceMotion)),
                        exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)) + shrinkVertically(AidenMotion.short(reduceMotion))
                    ) {
                        Text(
                            text = stringResource(R.string.chat_rename_saving),
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary
                        )
                    }
                }
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    AidenTonalButton(
                        text = stringResource(R.string.action_cancel),
                        onClick = ::requestClose,
                        enabled = !isSaving && !isDismissing,
                        modifier = Modifier.heightIn(min = 48.dp)
                    )
                    Button(
                        onClick = { submit() },
                        enabled = canSave && !isDismissing,
                        shape = AidenShape.Button,
                        colors = aidenFilledButtonColors(),
                        modifier = Modifier.heightIn(min = 48.dp)
                    ) {
                        if (isSaving) {
                            CircularProgressIndicator(
                                modifier = Modifier.size(16.dp).clearAndSetSemantics {
                                    contentDescription = savingDescription
                                },
                                strokeWidth = 2.dp,
                                color = LocalContentColor.current
                            )
                            Spacer(Modifier.width(6.dp))
                        }
                        Text(
                            text = if (isSaving) {
                                stringResource(R.string.chat_rename_saving)
                            } else {
                                stringResource(R.string.action_save)
                            },
                            style = MaterialTheme.typography.labelLarge
                        )
                    }
                }
            }
        }
    }
}

/** Transport-backed overload for screens that hold the chat's current revision. */
@Composable
fun AidenChatRenameDialog(
    chatId: String,
    revision: String,
    currentTitle: String,
    transport: AidenChatRenameTransport,
    onRenamed: (AidenChat) -> Unit,
    onDismissRequest: () -> Unit,
    modifier: Modifier = Modifier,
    title: String = stringResource(R.string.chat_rename_title)
) {
    val fallbackError = stringResource(R.string.chat_rename_error_default)
    val controller = remember(transport, fallbackError) { AidenChatRenameController(transport, fallbackError) }
    AidenChatRenameDialog(
        currentTitle = currentTitle,
        onDismissRequest = onDismissRequest,
        modifier = modifier,
        title = title,
        onRename = { cleaned ->
            when (val outcome = controller.rename(chatId, revision, currentTitle, cleaned)) {
                is AidenChatRenameOutcome.Success -> onRenamed(outcome.chat)
                is AidenChatRenameOutcome.Invalid -> throw IllegalStateException(fallbackError)
                is AidenChatRenameOutcome.Failure -> throw IllegalStateException(outcome.message)
            }
        }
    )
}
