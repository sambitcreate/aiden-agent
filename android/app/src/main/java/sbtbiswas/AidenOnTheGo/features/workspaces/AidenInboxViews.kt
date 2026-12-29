package sbtbiswas.AidenOnTheGo.features.workspaces

import android.content.res.Resources
import android.view.accessibility.AccessibilityManager
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.QuestionMark
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.MarkEmailRead
import androidx.compose.material.icons.outlined.PanTool
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.Terminal
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenApprovalCardTextFormat
import sbtbiswas.AidenOnTheGo.models.AidenApprovalDecision
import sbtbiswas.AidenOnTheGo.models.AidenApprovalPresentation
import sbtbiswas.AidenOnTheGo.models.AidenApprovalScope
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatTriageChange
import sbtbiswas.AidenOnTheGo.models.AidenInbox
import sbtbiswas.AidenOnTheGo.models.AidenInboxDuration
import sbtbiswas.AidenOnTheGo.models.AidenInboxProjection
import sbtbiswas.AidenOnTheGo.models.AidenInboxRow
import sbtbiswas.AidenOnTheGo.models.AidenInboxRowOffer
import sbtbiswas.AidenOnTheGo.models.AidenInboxSection
import sbtbiswas.AidenOnTheGo.models.AidenQuestionAnswerDraft
import sbtbiswas.AidenOnTheGo.models.AidenRemoteRunQuestion
import sbtbiswas.AidenOnTheGo.models.AidenSnoozeOption
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunApproval
import sbtbiswas.AidenOnTheGo.protocol.AidenCurrentRunPrompt
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWorkingIndicator
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import java.time.Duration
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.chrono.IsoChronology
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeFormatterBuilder
import java.time.format.FormatStyle
import java.time.format.TextStyle
import java.util.Locale
import java.util.UUID
import kotlin.math.roundToInt
import kotlin.math.sign

/**
 * What an Inbox row's trailing status says, as on iOS and the desktop. The
 * words come from strings.xml ([label], [spokenLabel]); [time] is the
 * snooze end or run length they carry.
 */
data class AidenInboxRowStatus(
    val kind: Kind? = null,
    val tone: Tone,
    val time: String? = null,
    val wait: String? = null
) {
    enum class Kind { APPROVAL, QUESTION, FAILED, WORKING, DONE, SNOOZED }
    enum class Tone { WARNING, DANGER, WORKING, PLAIN }

    fun label(res: Resources): String? = when (kind) {
        Kind.APPROVAL -> res.getString(R.string.inbox_status_approval)
        Kind.QUESTION -> res.getString(R.string.inbox_status_question)
        Kind.FAILED -> res.getString(R.string.inbox_status_failed)
        Kind.WORKING -> time?.let { res.getString(R.string.inbox_status_working_for, it) }
            ?: res.getString(R.string.inbox_status_working)
        Kind.DONE -> res.getString(R.string.inbox_status_done)
        Kind.SNOOZED -> res.getString(R.string.inbox_status_until, time)
        null -> null
    }

    fun spokenLabel(res: Resources): String? =
        if (kind == Kind.SNOOZED) res.getString(R.string.inbox_status_snoozed_until, time) else label(res)

    companion object {
        fun make(
            row: AidenInboxRow,
            now: Instant,
            zone: ZoneId = ZoneId.systemDefault(),
            locale: Locale = Locale.getDefault()
        ): AidenInboxRowStatus {
            val chat = row.summary
            return when (val section = row.placement.section) {
                AidenInboxSection.NEEDS_YOU -> {
                    val since = chat.attentionSince ?: chat.lastAssistantAt ?: chat.updatedAt
                    val wait = AidenInboxDuration.text(since, now)
                    when (row.placement.tier) {
                        AidenInbox.TIER_APPROVAL -> AidenInboxRowStatus(Kind.APPROVAL, Tone.WARNING, wait = wait)
                        AidenInbox.TIER_INPUT -> AidenInboxRowStatus(Kind.QUESTION, Tone.WARNING, wait = wait)
                        else -> AidenInboxRowStatus(Kind.FAILED, Tone.DANGER, wait = wait)
                    }
                }
                AidenInboxSection.WORKING -> AidenInboxRowStatus(
                    Kind.WORKING,
                    Tone.WORKING,
                    time = chat.runStartedAt?.let { AidenInboxDuration.text(it, now) }
                )
                AidenInboxSection.PINNED, AidenInboxSection.UPDATES, AidenInboxSection.EARLIER, null -> {
                    // Done comes first, as on the desktop: a row the host still
                    // holds done says so even while a snooze runs.
                    val snoozed = chat.snoozedUntil?.takeIf { AidenInbox.holdsSnooze(it, now) }
                    when {
                        AidenInbox.holdsDone(AidenInbox.Signals.of(chat, isOpen = false)) ->
                            AidenInboxRowStatus(Kind.DONE, Tone.PLAIN)
                        snoozed != null ->
                            AidenInboxRowStatus(Kind.SNOOZED, Tone.PLAIN, time = AidenInboxTimeText.weekdayTime(snoozed, zone, locale))
                        else -> {
                            // Updates wait on the reply; Pinned and Earlier on the last change.
                            val since = if (section == AidenInboxSection.UPDATES) chat.lastAssistantAt ?: chat.updatedAt
                            else chat.updatedAt
                            AidenInboxRowStatus(tone = Tone.PLAIN, wait = AidenInboxDuration.text(since, now))
                        }
                    }
                }
            }
        }

        /** "Title, workspace, status, wait, Unread", as the desktop names it. */
        fun accessibilityName(
            title: String,
            workspaceName: String?,
            spokenStatus: String?,
            wait: String?,
            unreadLabel: String?
        ): String =
            listOfNotNull(title, workspaceName, spokenStatus, wait, unreadLabel)
                .filter { it.isNotEmpty() }
                .joinToString(", ")
    }
}

/** One answer on an Inbox approval prompt. */
data class AidenInboxApprovalChoice(
    val id: String,
    val label: String,
    val fullLabel: String? = null,
    val detail: String? = null,
    val decision: AidenApprovalDecision,
    val scope: AidenApprovalScope,
    val answered: String
) {
    /** Spoken name starts with the visible label, then the full wording and detail when present. */
    val accessibilityLabel: String
        get() = listOfNotNull(label, fullLabel?.takeIf { it != label }, detail).joinToString(", ")
}

/** One quick reply on an Inbox question prompt. */
data class AidenInboxQuestionReply(
    val id: String,
    val text: String,
    val answer: String,
    val isRecommended: Boolean = false
)

/**
 * The localized copy the Inbox prompt builders use for fixed labels and notes. Host-supplied
 * words (card titles, button labels, summaries) stay as the Mac sent them.
 */
data class AidenInboxPromptCopy(
    val questionFallback: String,
    val reviewOnly: String,
    val scheduleWriteRequired: String,
    val taskOnComputer: String,
    val allowOnComputer: String,
    val cancel: String,
    val deny: String,
    val approveTask: String,
    val allowOnce: String,
    val thisChat: String,
    val always: String,
    val denied: String,
    val allowedOnce: String,
    val allowedInThisChat: String,
    val alwaysAllowedInThisWorkspace: String,
    val answeredReplyFormat: String,
    val answerFailed: String,
    val replyFailed: String
) {
    fun answeredReply(text: String): String =
        if (answeredReplyFormat.isEmpty()) text else String.format(Locale.getDefault(), answeredReplyFormat, text)

    companion object {
        val Empty = AidenInboxPromptCopy(
            questionFallback = "",
            reviewOnly = "",
            scheduleWriteRequired = "",
            taskOnComputer = "",
            allowOnComputer = "",
            cancel = "",
            deny = "",
            approveTask = "",
            allowOnce = "",
            thisChat = "",
            always = "",
            denied = "",
            allowedOnce = "",
            allowedInThisChat = "",
            alwaysAllowedInThisWorkspace = "",
            answeredReplyFormat = "",
            answerFailed = "",
            replyFailed = ""
        )

        fun fromResources(resources: Resources): AidenInboxPromptCopy = AidenInboxPromptCopy(
            questionFallback = resources.getString(R.string.inbox_prompt_question_fallback),
            reviewOnly = resources.getString(R.string.inbox_prompt_review_only),
            scheduleWriteRequired = resources.getString(R.string.inbox_prompt_schedule_write_required),
            taskOnComputer = resources.getString(R.string.inbox_prompt_task_on_computer),
            allowOnComputer = resources.getString(R.string.inbox_prompt_allow_on_computer),
            cancel = resources.getString(R.string.inbox_prompt_action_cancel),
            deny = resources.getString(R.string.inbox_prompt_action_deny),
            approveTask = resources.getString(R.string.inbox_prompt_action_approve_task),
            allowOnce = resources.getString(R.string.inbox_prompt_action_allow_once),
            thisChat = resources.getString(R.string.inbox_prompt_action_this_chat),
            always = resources.getString(R.string.inbox_prompt_action_always),
            denied = resources.getString(R.string.inbox_prompt_answered_denied),
            allowedOnce = resources.getString(R.string.inbox_prompt_answered_allowed_once),
            allowedInThisChat = resources.getString(R.string.inbox_prompt_answered_allowed_in_chat),
            alwaysAllowedInThisWorkspace = resources.getString(R.string.inbox_prompt_answered_always_allowed),
            answeredReplyFormat = resources.getString(R.string.inbox_prompt_answered_reply),
            answerFailed = resources.getString(R.string.inbox_prompt_answer_failed),
            replyFailed = resources.getString(R.string.inbox_prompt_reply_failed)
        )
    }
}

/** The localized prompt copy for this composition. */
@Composable
fun rememberAidenInboxPromptCopy(): AidenInboxPromptCopy {
    val resources = LocalResources.current
    return remember(resources) { AidenInboxPromptCopy.fromResources(resources) }
}

/** What this phone may do with a run's prompts on one machine (iOS AidenPendingPromptAccess parity). */
data class AidenInboxPromptAccess(
    val canObserve: Boolean = true,
    val canRespondToApprovals: Boolean = true,
    val canWriteSchedules: Boolean = true,
    val canRespondToQuestions: Boolean = true
)

/**
 * The card a Needs you row shows in place of the plain row, matching iOS AidenInboxPromptCard.
 * The Inbox feeds cards through [AidenInboxPrompts] so every decision is testable without a Mac.
 */
sealed interface AidenInboxPromptCardState {
    val asksApproval: Boolean
    val headline: String
    val failure: String? get() = null

    data class Loading(override val asksApproval: Boolean) : AidenInboxPromptCardState {
        override val headline: String get() = ""
    }

    data class Approval(
        override val headline: String,
        val command: String? = null,
        val note: String? = null,
        val deny: AidenInboxApprovalChoice? = null,
        val inlineAllows: List<AidenInboxApprovalChoice> = emptyList(),
        val moreAllows: List<AidenInboxApprovalChoice> = emptyList(),
        override val failure: String? = null
    ) : AidenInboxPromptCardState {
        override val asksApproval: Boolean get() = true

        /** Deny followed by the inline allows, in the order the buttons show. */
        val inlineChoices: List<AidenInboxApprovalChoice> get() = listOfNotNull(deny) + inlineAllows

        /** The one-time (or broadest available) allow that fills with the accent color. */
        val primaryChoiceId: String? get() = inlineAllows.lastOrNull { it.decision == AidenApprovalDecision.ALLOW }?.id

        val canRespond: Boolean get() = deny != null
    }

    data class Question(
        override val headline: String,
        val replies: List<AidenInboxQuestionReply> = emptyList(),
        val canRespond: Boolean = true,
        override val failure: String? = null
    ) : AidenInboxPromptCardState {
        override val asksApproval: Boolean get() = false
        val offersReplyInChat: Boolean get() = canRespond && replies.isEmpty()
        val saysAnswerOnComputer: Boolean get() = !canRespond
    }

    data class Answering(
        val line: String,
        override val asksApproval: Boolean,
        override val failure: String? = null
    ) : AidenInboxPromptCardState {
        override val headline: String get() = line
    }

    data class Answered(
        val line: String,
        override val asksApproval: Boolean,
        override val failure: String? = null
    ) : AidenInboxPromptCardState {
        override val headline: String get() = line
    }

    data class Unavailable(override val asksApproval: Boolean) : AidenInboxPromptCardState {
        override val headline: String get() = ""
    }
}

/** Pure builders behind the Inbox prompt card, matching the iOS pending-prompt projection. */
object AidenInboxPrompts {
    const val MAX_QUICK_REPLIES = 4

    /** One run approval rendered as an inline card: Deny first, then any allows the host offers. */
    fun approval(
        approval: AidenRemoteRunApproval,
        access: AidenInboxPromptAccess = AidenInboxPromptAccess(),
        copy: AidenInboxPromptCopy = AidenInboxPromptCopy.Empty
    ): AidenInboxPromptCardState.Approval {
        val automation = AidenApprovalPresentation.isAutomation(approval.toolName)
        val canRespond = access.canRespondToApprovals
        val canWriteSchedules = !automation || access.canWriteSchedules
        val hostCanAllow = approval.canAllow && approval.card?.allowOnMac == null
        val canAllow = canRespond && hostCanAllow && canWriteSchedules
        val card = approval.card
        val headline = card?.explanation?.trim()?.takeIf { it.isNotEmpty() }
            ?: card?.title?.trim()?.takeIf { it.isNotEmpty() }
            ?: approval.summary.trim().takeIf { it.isNotEmpty() }
            ?: AidenApprovalPresentation.title(approval.toolName)
        val command = card?.body?.takeIf { it.format == AidenApprovalCardTextFormat.COMMAND }?.text
        val note = when {
            !canRespond -> copy.reviewOnly
            !canWriteSchedules -> copy.scheduleWriteRequired
            card?.allowOnMac != null -> card.allowOnMac
            !approval.canAllow -> if (automation) copy.taskOnComputer else copy.allowOnComputer
            else -> null
        }
        val deny = if (!canRespond) null else if (card != null) {
            choiceFromButton(card.denyButton, approval.toolName, copy)
        } else {
            AidenInboxApprovalChoice(
                id = "${AidenApprovalDecision.DENY.name.lowercase()}:${AidenApprovalScope.ONCE.wireName}",
                label = if (automation) copy.cancel else copy.deny,
                decision = AidenApprovalDecision.DENY,
                scope = AidenApprovalScope.ONCE,
                answered = copy.denied
            )
        }
        val offeredScopes = when {
            automation -> listOf(AidenApprovalScope.ONCE)
            else -> (approval.scopes ?: listOf(AidenApprovalScope.ONCE)).ifEmpty { listOf(AidenApprovalScope.ONCE) }
        }
        val allows = if (!canAllow) emptyList() else if (card != null) {
            card.allowButtons
                .filter { it.effectiveScope in offeredScopes }
                .map { button -> choiceFromButton(button, approval.toolName, copy) }
        } else {
            offeredScopes.map { scope ->
                AidenInboxApprovalChoice(
                    id = "${AidenApprovalDecision.ALLOW.name.lowercase()}:${scope.wireName}",
                    label = when (scope) {
                        AidenApprovalScope.ONCE -> if (automation) copy.approveTask else copy.allowOnce
                        AidenApprovalScope.CHAT -> copy.thisChat
                        AidenApprovalScope.ALWAYS -> copy.always
                    },
                    detail = AidenApprovalPresentation.scopeDetail(scope, approval.toolName),
                    decision = AidenApprovalDecision.ALLOW,
                    scope = scope,
                    answered = when (scope) {
                        AidenApprovalScope.ONCE -> copy.allowedOnce
                        AidenApprovalScope.CHAT -> copy.allowedInThisChat
                        AidenApprovalScope.ALWAYS -> copy.alwaysAllowedInThisWorkspace
                    }
                )
            }
        }
        val once = allows.firstOrNull { it.scope == AidenApprovalScope.ONCE } ?: allows.lastOrNull()
        val broader = allows.filter { it != once }.sortedByDescending { scopeRank(it.scope) }
        val inlineAllows = listOfNotNull(broader.firstOrNull(), once)
        val moreAllows = broader.drop(1)
        return AidenInboxPromptCardState.Approval(
            headline = headline,
            command = command,
            note = note,
            deny = deny,
            inlineAllows = inlineAllows,
            moreAllows = moreAllows
        )
    }

    /** One run question rendered as an inline card, with quick replies only for one single choice. */
    fun question(
        question: AidenRemoteRunQuestion,
        canRespond: Boolean = true,
        copy: AidenInboxPromptCopy = AidenInboxPromptCopy.Empty
    ): AidenInboxPromptCardState.Question {
        val first = question.questions.firstOrNull()
        val replies = if (
            canRespond && question.questions.size == 1 && first != null && !first.multiSelect &&
            first.options.size in 1..MAX_QUICK_REPLIES
        ) {
            first.options.map { option ->
                val (text, recommended) = AidenQuestionAnswerDraft.recommendedLabel(option.label)
                AidenInboxQuestionReply(id = option.label, text = text, answer = option.label, isRecommended = recommended)
            }
        } else {
            emptyList()
        }
        return AidenInboxPromptCardState.Question(
            headline = first?.question?.trim()?.takeIf { it.isNotEmpty() } ?: copy.questionFallback,
            replies = replies,
            canRespond = canRespond
        )
    }

    /** The open prompt from a run snapshot, or null when the run has nothing to answer. */
    fun fromCurrentRunPrompt(
        prompt: AidenCurrentRunPrompt,
        access: AidenInboxPromptAccess = AidenInboxPromptAccess(),
        copy: AidenInboxPromptCopy = AidenInboxPromptCopy.Empty
    ): AidenInboxPromptCardState? = prompt.approvals.firstOrNull()?.let { approval(it, access, copy) }
        ?: prompt.questions.firstOrNull()?.let { question(it, access.canRespondToQuestions, copy) }

    private fun choiceFromButton(
        button: sbtbiswas.AidenOnTheGo.models.AidenApprovalCardButton,
        toolName: String,
        copy: AidenInboxPromptCopy
    ): AidenInboxApprovalChoice {
        val scope = button.effectiveScope
        val isAllow = button.decision == AidenApprovalDecision.ALLOW
        val label = if (isAllow && scope != AidenApprovalScope.ONCE) {
            when (scope) {
                AidenApprovalScope.CHAT -> copy.thisChat
                AidenApprovalScope.ALWAYS -> copy.always
                AidenApprovalScope.ONCE -> button.label
            }
        } else {
            button.label
        }
        return AidenInboxApprovalChoice(
            id = "${button.decision.name.lowercase()}:${scope.wireName}",
            label = label,
            fullLabel = button.label.takeIf { it != label },
            detail = if (isAllow) AidenApprovalPresentation.scopeDetail(scope, toolName) else null,
            decision = button.decision,
            scope = scope,
            answered = button.answered
        )
    }

    private fun scopeRank(scope: AidenApprovalScope): Int = when (scope) {
        AidenApprovalScope.ALWAYS -> 2
        AidenApprovalScope.CHAT -> 1
        AidenApprovalScope.ONCE -> 0
    }
}

/** Locale-aware Inbox times: the locale's short time, after a short weekday when it is not today. */
object AidenInboxTimeText {
    fun time(instant: Instant, zone: ZoneId, locale: Locale): String =
        DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).withLocale(locale).withZone(zone).format(instant)

    fun weekdayTime(instant: Instant, zone: ZoneId, locale: Locale): String {
        val timePattern = DateTimeFormatterBuilder.getLocalizedDateTimePattern(
            null, FormatStyle.SHORT, IsoChronology.INSTANCE, locale
        )
        return DateTimeFormatter.ofPattern("EEE $timePattern", locale).withZone(zone).format(instant)
    }
}

/** The snackbar line for an Inbox notice, matching the iOS banner. */
object AidenInboxNoticeText {
    /** What a landed change confirms, before it is worded. */
    sealed interface Confirmation {
        data object Done : Confirmation
        data class SnoozedToday(val time: String) : Confirmation
        data class SnoozedTomorrow(val time: String) : Confirmation
        data class SnoozedOn(val day: String, val time: String) : Confirmation
        data object Updated : Confirmation
    }

    fun message(
        res: Resources,
        notice: AidenInboxNotice,
        now: Instant,
        zone: ZoneId = ZoneId.systemDefault(),
        locale: Locale = Locale.getDefault()
    ): String = when (notice) {
        is AidenInboxNotice.Changed -> when (val confirmation = confirmation(notice.change, now, zone, locale)) {
            Confirmation.Done -> res.getString(R.string.inbox_notice_done)
            is Confirmation.SnoozedToday -> res.getString(R.string.inbox_notice_snoozed_today, confirmation.time)
            is Confirmation.SnoozedTomorrow -> res.getString(R.string.inbox_notice_snoozed_tomorrow, confirmation.time)
            is Confirmation.SnoozedOn -> res.getString(R.string.inbox_notice_snoozed_day, confirmation.day, confirmation.time)
            Confirmation.Updated -> res.getString(R.string.inbox_notice_updated)
        }
        is AidenInboxNotice.Conflict -> res.getString(R.string.inbox_notice_conflict)
        is AidenInboxNotice.UndoConflict -> res.getString(R.string.inbox_notice_undo_conflict)
        is AidenInboxNotice.TriageFailed -> res.getString(R.string.inbox_notice_triage_failed)
        is AidenInboxNotice.MarkReadFailed -> res.getString(R.string.inbox_notice_mark_read_failed)
    }

    fun confirmation(change: AidenChatTriageChange, now: Instant, zone: ZoneId, locale: Locale): Confirmation {
        if (change.done == true) return Confirmation.Done
        val snooze = change.snooze
        if (snooze is AidenChatTriageChange.Snooze.Until) {
            val date = snooze.at.atZone(zone)
            val time = AidenInboxTimeText.time(snooze.at, zone, locale)
            val today = now.atZone(zone).toLocalDate()
            return when (date.toLocalDate()) {
                today -> Confirmation.SnoozedToday(time)
                today.plusDays(1) -> Confirmation.SnoozedTomorrow(time)
                else -> Confirmation.SnoozedOn(date.dayOfWeek.getDisplayName(TextStyle.FULL, locale), time)
            }
        }
        return Confirmation.Updated
    }

    fun optionTime(option: AidenSnoozeOption, zone: ZoneId, locale: Locale = Locale.getDefault()): String =
        when (option.preset) {
            AidenSnoozeOption.Preset.HOUR, AidenSnoozeOption.Preset.EVENING ->
                AidenInboxTimeText.time(option.until, zone, locale)
            AidenSnoozeOption.Preset.TOMORROW, AidenSnoozeOption.Preset.NEXT_WEEK ->
                AidenInboxTimeText.weekdayTime(option.until, zone, locale)
        }
}

/**
 * Shows an Inbox notice as a snackbar, with Undo when the change can be put
 * back. A confirmation goes when its Undo window closes, as on the desktop,
 * even while queued behind another snackbar; with TalkBack it stays until
 * dismissed, and turning TalkBack on or off while it shows re-evaluates
 * that. One first shown past that window is dropped instead.
 * [onUndo] runs the inverse write against the revision the change left;
 * [onDismissed] gets the notice's id.
 */
@Composable
fun AidenInboxNoticeEffect(
    notice: AidenInboxNotice?,
    snackbarHostState: SnackbarHostState,
    onUndo: suspend (chatId: String, undo: AidenChatTriageChange, revision: Int) -> Unit,
    onDismissed: (UUID) -> Unit
) {
    val resources = LocalResources.current
    val talkBack = rememberTouchExplorationEnabled()
    val undoLabel = stringResource(R.string.inbox_action_undo)
    val currentOnUndo by rememberUpdatedState(onUndo)
    val currentOnDismissed by rememberUpdatedState(onDismissed)
    LaunchedEffect(notice?.id, talkBack) {
        val shown = notice ?: return@LaunchedEffect
        // Back on the screen after the Undo window: the confirmation is stale.
        if (shown is AidenInboxNotice.Changed && shown.isStale(Instant.now())) {
            currentOnDismissed(shown.id)
            return@LaunchedEffect
        }
        val undo = (shown as? AidenInboxNotice.Changed)?.undo
        val duration = if (talkBack) SnackbarDuration.Indefinite else SnackbarDuration.Long
        val show: suspend () -> SnackbarResult = {
            snackbarHostState.showSnackbar(
                message = AidenInboxNoticeText.message(resources, shown, Instant.now()),
                actionLabel = if (undo != null) undoLabel else null,
                withDismissAction = true,
                duration = duration
            )
        }
        // Cancelling showSnackbar takes the snackbar down, or drops it unshown.
        val closesAt = (shown as? AidenInboxNotice.Changed)?.takeIf { !talkBack }?.staleAt
        val result = if (closesAt == null) show()
        else withTimeoutOrNull(Duration.between(Instant.now(), closesAt).toMillis().coerceAtLeast(0)) { show() }
        if (result == SnackbarResult.ActionPerformed && shown is AidenInboxNotice.Changed && undo != null) {
            currentOnUndo(shown.chatId, undo, shown.revision)
        }
        currentOnDismissed(shown.id)
    }
}

/** Whether TalkBack (touch exploration) is on, following changes while shown. */
@Composable
private fun rememberTouchExplorationEnabled(): Boolean {
    val context = LocalContext.current
    val manager = remember(context) { context.getSystemService(AccessibilityManager::class.java) }
    var enabled by remember(manager) { mutableStateOf(manager?.isTouchExplorationEnabled == true) }
    DisposableEffect(manager) {
        val listener = AccessibilityManager.TouchExplorationStateChangeListener { enabled = it }
        manager?.addTouchExplorationStateChangeListener(listener)
        // A change between the first read and registering the listener.
        enabled = manager?.isTouchExplorationEnabled == true
        onDispose { manager?.removeTouchExplorationStateChangeListener(listener) }
    }
    return enabled
}

/** A small Beta capsule beside the Inbox title: secondary ink on a 12% fill. */
@Composable
fun AidenInboxBetaBadge(modifier: Modifier = Modifier) {
    val palette = AidenTheme.palette
    Text(
        stringResource(R.string.inbox_beta),
        style = MaterialTheme.typography.labelSmall,
        fontWeight = FontWeight.SemiBold,
        color = palette.secondary,
        modifier = modifier
            .background(palette.secondary.copy(alpha = 0.12f), RoundedCornerShape(50))
            .padding(horizontal = 7.dp, vertical = 2.dp)
    )
}

@Composable
fun AidenInboxSectionHeader(section: AidenInboxSection, count: Int, modifier: Modifier = Modifier) {
    val palette = AidenTheme.palette
    val title = stringResource(section.titleRes)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = modifier
            .fillMaxWidth()
            .padding(start = AidenUi.ScreenGutter + 8.dp, end = AidenUi.ScreenGutter, top = 14.dp, bottom = 4.dp)
            .semantics(mergeDescendants = true) { heading() }
    ) {
        if (section == AidenInboxSection.WORKING) AidenWorkingIndicator(size = 10.dp)
        Text(title, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold, color = palette.secondary)
        Text(count.toString(), style = MaterialTheme.typography.labelMedium, color = palette.secondary.copy(alpha = 0.7f))
    }
}

internal val AidenInboxSection.titleRes: Int
    get() = when (this) {
        AidenInboxSection.NEEDS_YOU -> R.string.inbox_section_needs_you
        AidenInboxSection.PINNED -> R.string.inbox_section_pinned
        AidenInboxSection.UPDATES -> R.string.inbox_section_updates
        AidenInboxSection.EARLIER -> R.string.inbox_section_earlier
        AidenInboxSection.WORKING -> R.string.inbox_section_working
    }

/** One action behind a swiped Inbox row. */
data class AidenInboxSwipeAction(
    val label: String,
    val icon: ImageVector,
    val tint: Color,
    val ink: Color,
    val testTag: String,
    val onClick: () -> Unit
)

/**
 * A Needs you row's inline prompt card (iOS AidenInboxPromptCard parity): the chat title,
 * status chip, wait and the prompt's own answers, so an approval or question can be
 * answered in place from the Inbox feed. When the prompt is loading, skeleton bars hold
 * the card's shape; a failed answer is shown under the answers for TalkBack to announce.
 */
@Composable
fun AidenInboxPromptCard(
    title: String,
    since: Instant,
    now: Instant,
    state: AidenInboxPromptCardState,
    onOpen: () -> Unit,
    onApprovalChoice: (AidenInboxApprovalChoice) -> Unit,
    onQuestionReply: (AidenInboxQuestionReply) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    failure: String? = state.failure
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val reduceMotion = aidenReduceMotion()
    val warningInk = palette.warningText
    val failureInk = palette.dangerText
    val statusLabel = stringResource(
        if (state.asksApproval) R.string.inbox_status_approval else R.string.inbox_status_question
    )
    val openLabel = stringResource(R.string.inbox_prompt_opens_chat)
    Surface(
        color = palette.raised,
        shape = MaterialTheme.shapes.extraLarge,
        modifier = modifier.fillMaxWidth().animateContentSize(AidenMotion.spatial(reduceMotion))
    ) {
        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .clickable(role = Role.Button, onClickLabel = openLabel) {
                        haptics.selection()
                        onOpen()
                    }
            ) {
                Box(
                    modifier = Modifier
                        .size(28.dp)
                        .background(palette.warning.copy(alpha = 0.12f), CircleShape),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        if (state.asksApproval) Icons.Outlined.PanTool else Icons.Default.QuestionMark,
                        contentDescription = null,
                        tint = warningInk,
                        modifier = Modifier.size(15.dp)
                    )
                }
                Text(
                    text = title,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f)
                )
                Text(
                    text = statusLabel,
                    style = MaterialTheme.typography.labelSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = warningInk,
                    maxLines = 1,
                    modifier = Modifier
                        .background(palette.warning.copy(alpha = 0.12f), RoundedCornerShape(50))
                        .padding(horizontal = 7.dp, vertical = 2.dp)
                )
                Text(
                    text = AidenInboxDuration.text(since, now),
                    style = MaterialTheme.typography.labelMedium,
                    color = palette.secondary,
                    maxLines = 1
                )
            }
            when (state) {
                is AidenInboxPromptCardState.Loading -> AidenInboxPromptLoading(state.asksApproval)
                is AidenInboxPromptCardState.Approval -> AidenInboxApprovalPromptBody(
                    state = state,
                    enabled = enabled,
                    onChoice = { choice ->
                        if (choice.decision == AidenApprovalDecision.ALLOW) haptics.success() else haptics.warning()
                        onApprovalChoice(choice)
                    }
                )
                is AidenInboxPromptCardState.Question -> AidenInboxQuestionPromptBody(
                    state = state,
                    enabled = enabled,
                    onOpen = {
                        haptics.selection()
                        onOpen()
                    },
                    onReply = { reply ->
                        haptics.success()
                        onQuestionReply(reply)
                    }
                )
                is AidenInboxPromptCardState.Answering -> AidenInboxPromptAnsweredLine(state.line)
                is AidenInboxPromptCardState.Answered -> AidenInboxPromptAnsweredLine(state.line)
                is AidenInboxPromptCardState.Unavailable -> Unit
            }
            if (failure != null) {
                Text(
                    text = failure,
                    style = MaterialTheme.typography.bodySmall,
                    color = failureInk,
                    modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }
                )
            }
        }
    }
}

@Composable
private fun AidenInboxPromptLoading(asksApproval: Boolean) {
    val label = stringResource(
        if (asksApproval) R.string.inbox_prompt_loading_approval else R.string.inbox_prompt_loading_question
    )
    Column(
        modifier = Modifier.fillMaxWidth().clearAndSetSemantics { contentDescription = label },
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        AidenSkeletonBlock(width = 220.dp, height = 12.dp)
        AidenSkeletonBlock(width = 150.dp, height = 12.dp)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
            repeat(3) {
                AidenSkeletonBlock(
                    modifier = Modifier.weight(1f),
                    width = null,
                    height = 40.dp,
                    shape = CircleShape
                )
            }
        }
    }
}

@Composable
private fun AidenInboxPromptAnsweredLine(line: String) {
    val palette = AidenTheme.palette
    val ink = palette.successText
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        Icon(
            Icons.Outlined.CheckCircle,
            contentDescription = null,
            tint = ink,
            modifier = Modifier.size(18.dp)
        )
        Text(
            text = line,
            style = MaterialTheme.typography.bodyMedium,
            fontWeight = FontWeight.SemiBold,
            color = ink,
            modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }
        )
    }
}

@Composable
private fun AidenInboxApprovalPromptBody(
    state: AidenInboxPromptCardState.Approval,
    enabled: Boolean,
    onChoice: (AidenInboxApprovalChoice) -> Unit
) {
    val palette = AidenTheme.palette
    Text(state.headline, style = MaterialTheme.typography.bodyMedium, color = palette.foreground)
    state.command?.let { command ->
        val commandDescription = stringResource(R.string.inbox_prompt_command_cd, command)
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(palette.canvas, RoundedCornerShape(12.dp))
                .padding(horizontal = 10.dp, vertical = 8.dp)
                .clearAndSetSemantics { contentDescription = commandDescription },
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.Top
        ) {
            Icon(
                Icons.Outlined.Terminal,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(14.dp)
            )
            SelectionContainer {
                Text(
                    text = command,
                    style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                    color = palette.foreground,
                    maxLines = 4,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
    }
    state.note?.let { note ->
        Text(note, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
    }
    if (state.inlineChoices.isNotEmpty() || state.moreAllows.isNotEmpty()) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            state.inlineChoices.forEach { choice ->
                AidenInboxPromptPillButton(
                    label = choice.label,
                    primary = choice.id == state.primaryChoiceId,
                    enabled = enabled,
                    onClick = { onChoice(choice) },
                    contentDescription = choice.accessibilityLabel,
                    modifier = Modifier.weight(1f)
                )
            }
            if (state.moreAllows.isNotEmpty()) {
                AidenInboxMoreChoicesMenu(
                    choices = state.moreAllows,
                    enabled = enabled,
                    onChoice = onChoice
                )
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AidenInboxQuestionPromptBody(
    state: AidenInboxPromptCardState.Question,
    enabled: Boolean,
    onOpen: () -> Unit,
    onReply: (AidenInboxQuestionReply) -> Unit
) {
    val palette = AidenTheme.palette
    Text(state.headline, style = MaterialTheme.typography.bodyMedium, color = palette.foreground)
    if (state.replies.isNotEmpty()) {
        val recommendedLabel = stringResource(R.string.inbox_prompt_recommended)
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            state.replies.forEach { reply ->
                AidenInboxPromptReplyButton(
                    reply = reply,
                    enabled = enabled,
                    accessibilityLabel = if (reply.isRecommended) "${reply.text}, $recommendedLabel" else reply.text,
                    onClick = { onReply(reply) }
                )
            }
        }
    } else if (state.canRespond) {
        AidenInboxPromptPillButton(
            label = stringResource(R.string.inbox_prompt_reply_in_chat),
            primary = false,
            enabled = enabled,
            onClick = onOpen
        )
    } else {
        Text(
            text = stringResource(R.string.inbox_prompt_answer_on_computer),
            style = MaterialTheme.typography.bodySmall,
            color = palette.secondary
        )
    }
}

@Composable
private fun AidenInboxPromptPillButton(
    label: String,
    primary: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    contentDescription: String? = null
) {
    val palette = AidenTheme.palette
    val fill = if (primary) {
        if (enabled) palette.accentFill.fill else palette.accentFill.fill.copy(alpha = 0.38f)
    } else {
        palette.secondary.copy(alpha = if (enabled) 0.12f else 0.06f)
    }
    val content = when {
        primary && enabled -> palette.accentFill.content
        primary -> palette.accentFill.content.copy(alpha = 0.6f)
        enabled -> palette.foreground
        else -> palette.secondary
    }
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = RoundedCornerShape(50),
        color = fill,
        contentColor = content,
        modifier = modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .semantics { if (contentDescription != null) this.contentDescription = contentDescription }
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 10.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = content,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                textAlign = TextAlign.Center
            )
        }
    }
}

@Composable
private fun AidenInboxPromptReplyButton(
    reply: AidenInboxQuestionReply,
    enabled: Boolean,
    accessibilityLabel: String,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = RoundedCornerShape(50),
        color = palette.secondary.copy(alpha = if (enabled) 0.12f else 0.06f),
        contentColor = if (enabled) palette.foreground else palette.secondary,
        modifier = Modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .semantics { contentDescription = accessibilityLabel }
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            Text(
                text = reply.text,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = if (enabled) palette.foreground else palette.secondary,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis
            )
            if (reply.isRecommended) {
                Icon(
                    Icons.Default.Star,
                    contentDescription = null,
                    tint = palette.accentText,
                    modifier = Modifier.size(12.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenInboxMoreChoicesMenu(
    choices: List<AidenInboxApprovalChoice>,
    enabled: Boolean,
    onChoice: (AidenInboxApprovalChoice) -> Unit
) {
    val palette = AidenTheme.palette
    var expanded by remember { mutableStateOf(false) }
    Box {
        IconButton(
            onClick = { expanded = true },
            enabled = enabled,
            modifier = Modifier.size(AidenUi.MinimumTouchTarget)
        ) {
            Icon(
                Icons.Default.MoreHoriz,
                contentDescription = stringResource(R.string.inbox_prompt_more_answers),
                tint = palette.foreground
            )
        }
        DropdownMenu(
            expanded = expanded,
            onDismissRequest = { expanded = false },
            shape = MaterialTheme.shapes.medium,
            containerColor = MaterialTheme.colorScheme.surfaceContainerHighest
        ) {
            choices.forEach { choice ->
                DropdownMenuItem(
                    text = {
                        Column {
                            Text(
                                choice.fullLabel ?: choice.label,
                                style = MaterialTheme.typography.bodyMedium,
                                color = palette.foreground
                            )
                            choice.detail?.let { detail ->
                                Text(detail, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                            }
                        }
                    },
                    onClick = {
                        expanded = false
                        onChoice(choice)
                    },
                    modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                )
            }
        }
    }
}

/**
 * One compact Inbox row: unread dot, title, workspace, status and wait.
 * Swiping toward the end reveals Mark read; toward the start reveals Done
 * and Snooze. TalkBack gets the same actions as custom actions.
 */
@Composable
fun AidenInboxRowView(
    row: AidenInboxRow,
    workspaceName: String?,
    now: Instant,
    offer: AidenInboxRowOffer,
    onOpen: () -> Unit,
    onMarkRead: () -> Unit,
    onDone: () -> Unit,
    onSnooze: () -> Unit,
    modifier: Modifier = Modifier,
    swipe: AidenInboxSwipeState = remember { AidenInboxSwipeState() },
    prompt: AidenInboxPromptCardState? = null,
    onPromptOpen: () -> Unit = onOpen,
    onApprovalChoice: (AidenInboxApprovalChoice) -> Unit = {},
    onQuestionReply: (AidenInboxQuestionReply) -> Unit = {}
) {
    val palette = AidenTheme.palette
    val res = LocalResources.current
    val chat = row.summary
    val title = chat.title.ifBlank { stringResource(R.string.workspace_new_chat) }
    if (prompt != null && prompt !is AidenInboxPromptCardState.Unavailable) {
        AidenInboxPromptCard(
            title = title,
            since = chat.attentionSince ?: chat.lastAssistantAt ?: chat.updatedAt,
            now = now,
            state = prompt,
            onOpen = onPromptOpen,
            onApprovalChoice = onApprovalChoice,
            onQuestionReply = onQuestionReply,
            modifier = modifier
                .fillMaxWidth()
                .padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
                .testTag("inbox_row_${chat.id}")
        )
        return
    }
    val status = AidenInboxRowStatus.make(row, now)
    val statusLabel = status.label(res)
    val name = AidenInboxRowStatus.accessibilityName(
        title,
        workspaceName,
        status.spokenLabel(res),
        status.wait,
        if (chat.unread) stringResource(R.string.inbox_status_unread) else null
    )
    val workingLabel = stringResource(R.string.inbox_status_working)
    val markReadLabel = stringResource(R.string.inbox_action_mark_read)
    val doneLabel = stringResource(if (offer.undone) R.string.inbox_action_undone else R.string.inbox_action_done)
    val snoozeLabel = stringResource(if (offer.wake) R.string.inbox_action_wake else R.string.inbox_action_snooze)
    val openLabel = stringResource(R.string.inbox_action_open)
    val leading = buildList {
        if (offer.markRead) add(AidenInboxSwipeAction(markReadLabel, Icons.Outlined.MarkEmailRead, palette.accent, palette.accentText, "inbox_mark_read_${chat.id}", onMarkRead))
    }
    val trailing = buildList {
        if (offer.done || offer.undone) add(AidenInboxSwipeAction(doneLabel, Icons.Outlined.CheckCircle, palette.success, palette.successText, "inbox_done_${chat.id}", onDone))
        if (offer.snooze || offer.wake) add(AidenInboxSwipeAction(snoozeLabel, Icons.Outlined.Schedule, palette.warning, palette.warningText, "inbox_snooze_${chat.id}", onSnooze))
    }
    AidenInboxSwipeRow(
        key = chat.id,
        swipe = swipe,
        leading = leading,
        trailing = trailing,
        modifier = modifier.testTag("inbox_row_${chat.id}")
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .clickable(onClick = onOpen)
                .clearAndSetSemantics {
                    contentDescription = name
                    role = Role.Button
                    onClick(label = openLabel) { onOpen(); true }
                    customActions = (leading + trailing).map { action ->
                        CustomAccessibilityAction(action.label) { action.onClick(); true }
                    }
                }
                .padding(horizontal = AidenUi.ScreenGutter + 8.dp, vertical = 7.dp)
        ) {
            Box(
                Modifier
                    .size(7.dp)
                    .background(if (chat.unread) palette.accent else Color.Transparent, CircleShape)
            )
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                Text(
                    title,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = if (chat.unread) FontWeight.SemiBold else FontWeight.Medium,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                if (!workspaceName.isNullOrEmpty()) {
                    Text(
                        workspaceName,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
            if (status.tone == AidenInboxRowStatus.Tone.WORKING) {
                AidenWorkingIndicator(size = 12.dp, contentDescription = workingLabel)
            }
            statusLabel?.let { label ->
                when (status.tone) {
                    AidenInboxRowStatus.Tone.WARNING, AidenInboxRowStatus.Tone.DANGER -> {
                        val tint = if (status.tone == AidenInboxRowStatus.Tone.DANGER) palette.danger else palette.warning
                        val ink = if (status.tone == AidenInboxRowStatus.Tone.DANGER) palette.dangerText else palette.warningText
                        Text(
                            label,
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = ink,
                            maxLines = 1,
                            modifier = Modifier
                                .background(tint.copy(alpha = 0.12f), RoundedCornerShape(50))
                                .padding(horizontal = 7.dp, vertical = 2.dp)
                        )
                    }
                    AidenInboxRowStatus.Tone.WORKING, AidenInboxRowStatus.Tone.PLAIN ->
                        Text(label, style = MaterialTheme.typography.labelMedium, color = palette.secondary, maxLines = 1)
                }
            }
            status.wait?.let { Text(it, style = MaterialTheme.typography.labelMedium, color = palette.secondary, maxLines = 1) }
        }
    }
}

private val SwipeActionWidth = 84.dp

/**
 * Which Inbox row is swiped open. Opening one row closes the others, as
 * in a mail list.
 */
@Stable
class AidenInboxSwipeState {
    var openKey by mutableStateOf<String?>(null)
}

/**
 * A row that slides to reveal its actions and settles open or closed. The
 * offset is logical, so the leading actions sit at the start in either
 * layout direction. Reduce Motion snaps instead of springing.
 */
@Composable
private fun AidenInboxSwipeRow(
    key: String,
    swipe: AidenInboxSwipeState,
    leading: List<AidenInboxSwipeAction>,
    trailing: List<AidenInboxSwipeAction>,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit
) {
    val palette = AidenTheme.palette
    val density = LocalDensity.current
    val direction = if (LocalLayoutDirection.current == LayoutDirection.Rtl) -1f else 1f
    val leadingPx = with(density) { (SwipeActionWidth * leading.size).toPx() }
    val trailingPx = with(density) { (SwipeActionWidth * trailing.size).toPx() }
    val offset = remember { Animatable(0f) }
    val scope = rememberCoroutineScope()
    val reduceMotion = aidenReduceMotion()
    fun settle(target: Float) {
        if (target != 0f) swipe.openKey = key
        else if (swipe.openKey == key) swipe.openKey = null
        scope.launch { offset.animateTo(target, AidenMotion.spatial(reduceMotion)) }
    }
    // Another row opening closes this one.
    LaunchedEffect(swipe.openKey) {
        if (swipe.openKey != key && offset.value != 0f) offset.animateTo(0f, AidenMotion.spatial(reduceMotion))
    }
    // A row that loses its actions (it moved section) closes.
    LaunchedEffect(leadingPx, trailingPx) {
        if (offset.value > leadingPx || offset.value < -trailingPx) {
            offset.snapTo(0f)
            if (swipe.openKey == key) swipe.openKey = null
        }
    }
    val dragState = rememberDraggableState { delta ->
        scope.launch { offset.snapTo((offset.value + delta * direction).coerceIn(-trailingPx, leadingPx)) }
    }
    // Only the side that shows is read in composition; the offset itself is
    // read in the layout phase, so dragging doesn't recompose the row.
    val shown by remember { derivedStateOf { sign(offset.value) } }
    Box(modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
        if (shown > 0f) {
            Row(Modifier.fillMaxHeight().fillMaxWidth(), horizontalArrangement = Arrangement.Start) {
                leading.forEach { action -> AidenInboxSwipeButton(action) { settle(0f); action.onClick() } }
            }
        } else if (shown < 0f) {
            Row(Modifier.fillMaxHeight().fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                trailing.forEach { action -> AidenInboxSwipeButton(action) { settle(0f); action.onClick() } }
            }
        }
        Box(
            Modifier
                .offset { IntOffset((offset.value * direction).roundToInt(), 0) }
                .draggable(
                    state = dragState,
                    orientation = Orientation.Horizontal,
                    enabled = leading.isNotEmpty() || trailing.isNotEmpty(),
                    onDragStarted = { swipe.openKey = key },
                    onDragStopped = { velocity ->
                        val logicalVelocity = velocity * direction
                        val value = offset.value
                        val target = when {
                            value > 0f && (value > leadingPx / 2 || logicalVelocity > 1200f) -> leadingPx
                            value < 0f && (value < -trailingPx / 2 || logicalVelocity < -1200f) -> -trailingPx
                            else -> 0f
                        }
                        settle(target)
                    }
                )
                .background(palette.canvas)
        ) { content() }
    }
}

@Composable
private fun AidenInboxSwipeButton(action: AidenInboxSwipeAction, onClick: () -> Unit) {
    val ink = action.ink
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
        modifier = Modifier
            .width(SwipeActionWidth)
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .fillMaxHeight()
            .background(action.tint.copy(alpha = 0.12f))
            .clickable(onClickLabel = action.label, role = Role.Button, onClick = onClick)
            .testTag(action.testTag)
    ) {
        Icon(action.icon, contentDescription = null, tint = ink, modifier = Modifier.size(20.dp))
        Spacer(Modifier.height(2.dp))
        Text(action.label, style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.SemiBold, color = ink, maxLines = 1)
    }
}

/** The "Snooze until" chooser: the four presets, each with its time. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenInboxSnoozeSheet(
    now: Instant,
    onPick: (Instant) -> Unit,
    onDismiss: () -> Unit,
    zone: ZoneId = ZoneId.systemDefault()
) {
    val palette = AidenTheme.palette
    val options = remember(now, zone) { AidenSnoozeOption.options(now, zone) }
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = palette.raised,
        shape = BottomSheetDefaults.ExpandedShape
    ) {
        Column(Modifier.fillMaxWidth().padding(bottom = 24.dp)) {
            Text(
                stringResource(R.string.inbox_snooze_title),
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                modifier = Modifier
                    .padding(horizontal = AidenUi.ScreenGutter + 4.dp, vertical = 8.dp)
                    .semantics { heading() }
            )
            options.forEach { option ->
                Surface(
                    onClick = { onPick(option.until) },
                    color = Color.Transparent,
                    shape = MaterialTheme.shapes.large,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 8.dp)
                        .testTag("inbox_snooze_${option.preset.name.lowercase()}")
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = AidenUi.MinimumTouchTarget)
                            .padding(horizontal = AidenUi.ScreenGutter - 4.dp, vertical = 12.dp)
                    ) {
                        Text(
                            stringResource(option.preset.titleRes),
                            style = MaterialTheme.typography.bodyLarge,
                            color = palette.foreground,
                            modifier = Modifier.weight(1f)
                        )
                        Text(
                            AidenInboxNoticeText.optionTime(option, zone),
                            style = MaterialTheme.typography.bodyMedium,
                            color = palette.secondary
                        )
                    }
                }
            }
        }
    }
}

private val AidenSnoozeOption.Preset.titleRes: Int
    get() = when (this) {
        AidenSnoozeOption.Preset.HOUR -> R.string.inbox_snooze_hour
        AidenSnoozeOption.Preset.EVENING -> R.string.inbox_snooze_evening
        AidenSnoozeOption.Preset.TOMORROW -> R.string.inbox_snooze_tomorrow
        AidenSnoozeOption.Preset.NEXT_WEEK -> R.string.inbox_snooze_next_week
    }

/**
 * What the host lets Inbox rows offer: read markers, and triage with
 * chat:write. A value, so rows recompose when the host's features or the
 * negotiated access arrive after the list.
 */
@Immutable
data class AidenInboxRowOffers(
    val supportsReadState: Boolean = false,
    val supportsTriage: Boolean = false,
    val openChatId: String? = null
) {
    fun offer(summary: AidenChatSummary, now: Instant): AidenInboxRowOffer = AidenInbox.rowOffer(
        summary,
        isOpen = summary.id == openChatId,
        now = now,
        supportsReadState = supportsReadState,
        supportsTriage = supportsTriage
    )
}

/**
 * The Inbox sections in the desktop's order, each under a header with its
 * count, with Show more under a capped Earlier. Each row's swipe actions
 * follow [AidenInbox.rowOffer]; one row is swiped open at a time.
 */
fun LazyListScope.aidenInboxItems(
    projection: AidenInboxProjection,
    workspaceNames: Map<String, String>,
    now: Instant,
    offers: AidenInboxRowOffers,
    swipe: AidenInboxSwipeState,
    onOpen: (String) -> Unit,
    onMarkRead: (String) -> Unit,
    onDone: (String) -> Unit,
    onSnooze: (String) -> Unit,
    onShowMore: () -> Unit,
    promptFor: (AidenInboxRow) -> AidenInboxPromptCardState? = { null },
    onPromptOpen: ((String) -> Unit)? = null,
    onApprovalChoice: (String, AidenInboxApprovalChoice) -> Unit = { _, _ -> },
    onQuestionReply: (String, AidenInboxQuestionReply) -> Unit = { _, _ -> }
) {
    AidenInboxSection.entries.forEach { section ->
        val rows = projection.rows(section)
        if (rows.isEmpty()) return@forEach
        item(key = "inbox-header-${section.name}", contentType = "inbox-header") {
            AidenInboxSectionHeader(section, rows.size)
        }
        items(rows, key = { "inbox-${it.id}" }, contentType = { "inbox-row" }) { row ->
            val chat = row.summary
            AidenInboxRowView(
                row = row,
                workspaceName = workspaceNames[chat.workspaceId],
                now = now,
                offer = offers.offer(chat, now),
                swipe = swipe,
                prompt = promptFor(row),
                onPromptOpen = { (onPromptOpen ?: onOpen)(chat.id) },
                onApprovalChoice = { choice -> onApprovalChoice(chat.id, choice) },
                onQuestionReply = { reply -> onQuestionReply(chat.id, reply) },
                onOpen = { onOpen(chat.id) },
                onMarkRead = { onMarkRead(chat.id) },
                onDone = { onDone(chat.id) },
                onSnooze = { onSnooze(chat.id) }
            )
        }
        if (section == AidenInboxSection.EARLIER && projection.earlierOverflow > 0) {
            item(key = "inbox-show-more") {
                val palette = AidenTheme.palette
                Text(
                    pluralStringResource(R.plurals.workspace_home_show_more, projection.earlierOverflow, projection.earlierOverflow),
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                    color = palette.secondary,
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = AidenUi.MinimumTouchTarget)
                        .clickable(role = Role.Button, onClick = onShowMore)
                        .padding(start = AidenUi.ScreenGutter + 25.dp, top = 14.dp, bottom = 14.dp)
                )
            }
        }
    }
}
