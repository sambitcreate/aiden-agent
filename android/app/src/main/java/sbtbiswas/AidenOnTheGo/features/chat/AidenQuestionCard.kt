package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CheckBox
import androidx.compose.material.icons.filled.CheckBoxOutlineBlank
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.QuestionMark
import androidx.compose.material.icons.filled.RadioButtonChecked
import androidx.compose.material.icons.filled.RadioButtonUnchecked
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.models.AidenPendingQuestion
import sbtbiswas.AidenOnTheGo.models.AidenQuestionAnswerDraft
import sbtbiswas.AidenOnTheGo.models.AidenQuestionRespondRequest
import sbtbiswas.AidenOnTheGo.ui.theme.AidenConnectedColumn
import sbtbiswas.AidenOnTheGo.ui.theme.AidenGroupCard
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenGroupItemShape
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import androidx.compose.ui.res.stringResource
import sbtbiswas.AidenOnTheGo.R

/** `ask_user_question` prompt card (iOS parity: AidenQuestionCard). All
 * questions appear one at a time; a non-blank custom draft overrides that question's
 * option selections, and unaddressed questions are sent as skipped. */
@Composable
fun AidenQuestionCard(
    prompt: AidenPendingQuestion,
    enabled: Boolean,
    onSubmit: (AidenQuestionRespondRequest) -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val reduceMotion = aidenReduceMotion()
    var activeIndex by remember(prompt.id) { mutableIntStateOf(0) }
    val customAnswerDescription = stringResource(R.string.chat_question_custom_answer_cd)
    val typeSomethingDescription = stringResource(R.string.chat_question_type_something_cd)
    // Options the agent recommends start selected.
    var selections by remember(prompt.id) {
        mutableStateOf(AidenQuestionAnswerDraft.recommendedSelections(prompt.questions))
    }
    var customDrafts by remember(prompt.id) { mutableStateOf(mapOf<Int, String>()) }
    var customOpen by remember(prompt.id) { mutableStateOf(setOf<Int>()) }

    val answers = AidenQuestionAnswerDraft.answers(
        questions = prompt.questions,
        selections = selections,
        customAnswers = customDrafts
    )

    Card(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 6.dp)
            .shadow(elevation = 8.dp, shape = MaterialTheme.shapes.extraLarge),
        colors = CardDefaults.cardColors(containerColor = palette.raised),
        shape = MaterialTheme.shapes.extraLarge
    ) {
        val maxCardHeight = with(LocalDensity.current) { LocalWindowInfo.current.containerSize.height.toDp() } * 0.55f
        Column(modifier = Modifier
            .heightIn(max = maxCardHeight)
            .animateContentSize(AidenMotion.spatial(reduceMotion))
            .verticalScroll(rememberScrollState())
            .padding(14.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(
                    modifier = Modifier
                        .size(32.dp)
                        .background(palette.accent.copy(alpha = 0.12f), CircleShape),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        Icons.Default.QuestionMark,
                        contentDescription = null,
                        tint = palette.accent,
                        modifier = Modifier.size(18.dp)
                    )
                }
                Spacer(modifier = Modifier.width(10.dp))
                Column {
                    Text(
                        text = stringResource(R.string.chat_question_title),
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.Bold,
                        color = palette.foreground
                    )
                    val hasRecommendation = remember(prompt.id) {
                        AidenQuestionAnswerDraft.recommendedSelections(prompt.questions).isNotEmpty()
                    }
                    Text(
                        text = when {
                            prompt.questions.size > 1 && hasRecommendation ->
                                stringResource(R.string.chat_question_multi_recommended_hint)
                            prompt.questions.size > 1 -> stringResource(R.string.chat_question_multi_hint)
                            hasRecommendation -> stringResource(R.string.chat_question_single_recommended_hint)
                            else -> stringResource(R.string.chat_question_single_hint)
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                }
            }
            Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).selectableGroup()) {
                prompt.questions.forEachIndexed { index, question ->
                    Text(
                        text = "${index + 1}. ${question.header}",
                        style = MaterialTheme.typography.labelLarge,
                        color = if (index == activeIndex) palette.foreground else palette.secondary,
                        modifier = Modifier
                            .heightIn(min = AidenUi.MinimumTouchTarget)
                            .clip(RoundedCornerShape(12.dp))
                            .background(if (index == activeIndex) palette.canvas else palette.raised)
                            .selectable(selected = index == activeIndex, enabled = enabled, role = Role.Tab,
                                onClick = {
                                    haptics.selection()
                                    activeIndex = index
                                })
                            .padding(horizontal = 12.dp, vertical = 14.dp)
                    )
                }
            }
            prompt.questions.getOrNull(activeIndex)?.let { question ->
                val index = activeIndex
                Spacer(modifier = Modifier.height(10.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = question.header,
                        style = MaterialTheme.typography.labelSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.secondary,
                        modifier = Modifier
                            .background(palette.canvas, RoundedCornerShape(50))
                            .padding(horizontal = 8.dp, vertical = 3.dp)
                    )
                    if (question.multiSelect) {
                        Spacer(modifier = Modifier.width(6.dp))
                        Text(
                            text = stringResource(R.string.chat_question_select_all),
                            style = MaterialTheme.typography.labelSmall,
                            color = palette.secondary
                        )
                    }
                }
                Spacer(modifier = Modifier.height(6.dp))
                Text(
                    text = question.question,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                    color = palette.foreground
                )
                Spacer(modifier = Modifier.height(6.dp))
                val groupCount = question.options.size + 1
                AidenConnectedColumn(
                    modifier = if (question.multiSelect) Modifier else Modifier.selectableGroup()
                ) {
                    question.options.forEachIndexed { optionIndex, option ->
                        val selected = selections[index]?.contains(option.label) == true
                        val (labelText, recommended) = AidenQuestionAnswerDraft.recommendedLabel(option.label)
                        val interaction = remember { MutableInteractionSource() }
                        AidenGroupCard(
                            index = optionIndex,
                            count = groupCount,
                            selected = selected,
                            containerColor = palette.canvas,
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.Top,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            modifier = Modifier
                                .clip(aidenGroupItemShape(optionIndex, groupCount))
                                .tactilePress(interaction, targetScale = 0.985f)
                                .toggleable(
                                    value = selected,
                                    enabled = enabled,
                                    role = if (question.multiSelect) Role.Checkbox else Role.RadioButton,
                                    interactionSource = interaction,
                                    indication = ripple(),
                                    onValueChange = {
                                        haptics.selection()
                                        selections = AidenQuestionAnswerDraft.toggled(
                                            selections = selections,
                                            questionIndex = index,
                                            label = option.label,
                                            multiSelect = question.multiSelect
                                        )
                                    }
                                )
                        ) {
                            Icon(
                                if (question.multiSelect) {
                                    if (selected) Icons.Default.CheckBox else Icons.Default.CheckBoxOutlineBlank
                                } else {
                                    if (selected) Icons.Default.RadioButtonChecked else Icons.Default.RadioButtonUnchecked
                                },
                                contentDescription = null,
                                tint = if (selected) palette.accent else palette.secondary,
                                modifier = Modifier.size(20.dp)
                            )
                            Column(modifier = Modifier.weight(1f)) {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Text(
                                        text = labelText,
                                        style = MaterialTheme.typography.bodyMedium,
                                        color = palette.foreground,
                                        modifier = Modifier.weight(1f, fill = false)
                                    )
                                    if (recommended) {
                                        Spacer(modifier = Modifier.width(6.dp))
                                        Text(
                                            text = stringResource(R.string.chat_question_recommended),
                                            style = MaterialTheme.typography.labelSmall,
                                            fontWeight = FontWeight.SemiBold,
                                            color = palette.accentText,
                                            modifier = Modifier
                                                .background(palette.accent.copy(alpha = 0.12f), RoundedCornerShape(50))
                                                .padding(horizontal = 6.dp, vertical = 2.dp)
                                        )
                                    }
                                }
                                Text(
                                    text = option.description,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.secondary
                                )
                            }
                        }
                    }
                    if (customOpen.contains(index)) {
                        val draftValue = customDrafts[index] ?: ""
                        AidenGroupCard(
                            index = groupCount - 1,
                            count = groupCount,
                            containerColor = palette.canvas,
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 0.dp)
                        ) {
                            BasicTextField(
                                value = draftValue,
                                onValueChange = { next ->
                                    customDrafts = if (next.isEmpty()) customDrafts - index else customDrafts + (index to next)
                                },
                                enabled = enabled,
                                textStyle = MaterialTheme.typography.bodyMedium.copy(color = palette.foreground),
                                cursorBrush = SolidColor(palette.accent),
                                modifier = Modifier
                                    .weight(1f)
                                    .semantics { contentDescription = customAnswerDescription }
                            ) { innerTextField ->
                                Box(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .heightIn(min = AidenUi.MinimumTouchTarget),
                                    contentAlignment = Alignment.CenterStart
                                ) {
                                    if (draftValue.isEmpty()) {
                                        Text(
                                            text = stringResource(R.string.chat_question_custom_placeholder),
                                            style = MaterialTheme.typography.bodyMedium,
                                            color = palette.secondary
                                        )
                                    }
                                    innerTextField()
                                }
                            }
                        }
                    } else {
                        AidenGroupCard(
                            index = groupCount - 1,
                            count = groupCount,
                            onClick = {
                                haptics.selection()
                                customOpen = customOpen + index
                            },
                            enabled = enabled,
                            containerColor = palette.canvas,
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 10.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.semantics {
                                contentDescription = typeSomethingDescription
                            }
                        ) {
                            Icon(
                                Icons.Default.Edit,
                                contentDescription = null,
                                tint = palette.secondary,
                                modifier = Modifier.size(14.dp)
                            )
                            Text(
                                text = stringResource(R.string.chat_question_type_something),
                                style = MaterialTheme.typography.bodySmall,
                                fontWeight = FontWeight.Medium,
                                color = palette.secondary
                            )
                        }
                    }
                }
            }
            if (!prompt.canRespond) {
                Spacer(modifier = Modifier.height(8.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(
                        Icons.Default.Lock,
                        contentDescription = null,
                        tint = palette.secondary,
                        modifier = Modifier.size(14.dp)
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(
                        text = stringResource(R.string.chat_question_cannot_respond),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                }
            } else {
                Spacer(modifier = Modifier.height(10.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.End
                ) {
                    AidenTonalButton(
                        text = stringResource(R.string.chat_question_skip),
                        onClick = {
                            haptics.warning()
                            onSubmit(AidenQuestionRespondRequest(cancelled = true, answers = emptyList()))
                        },
                        enabled = enabled,
                        modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                    )
                    Spacer(modifier = Modifier.width(10.dp))
                    AidenPrimaryButton(
                        text = if (activeIndex < prompt.questions.lastIndex) {
                            stringResource(R.string.chat_question_next)
                        } else {
                            stringResource(R.string.chat_question_submit)
                        },
                        onClick = {
                            if (activeIndex < prompt.questions.lastIndex) {
                                haptics.selection()
                                activeIndex += 1
                            } else {
                                haptics.success()
                                onSubmit(AidenQuestionRespondRequest(cancelled = false, answers = answers))
                            }
                        },
                        enabled = enabled && (activeIndex < prompt.questions.lastIndex || answers.isNotEmpty()),
                        modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                    )
                }
            }
        }
    }
}
