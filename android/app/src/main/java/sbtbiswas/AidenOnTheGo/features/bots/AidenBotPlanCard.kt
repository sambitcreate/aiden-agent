package sbtbiswas.AidenOnTheGo.features.bots

import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.RadioButtonUnchecked
import androidx.compose.material.icons.outlined.RemoveCircleOutline
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenBotPlanDecision
import sbtbiswas.AidenOnTheGo.models.AidenBotPlanStatus
import sbtbiswas.AidenOnTheGo.models.AidenBotPlanStepStatus
import sbtbiswas.AidenOnTheGo.models.AidenRemoteBotPlan
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import java.time.Instant
import kotlin.math.ceil

/** Bounded keyboard/assistive-scrollable review with decisions outside its scroll area. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun AidenBotPlanCard(
    plan: AidenRemoteBotPlan,
    botName: String,
    canAnswer: Boolean,
    error: String?,
    onRespond: (AidenBotPlanDecision) -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val reduceMotion = aidenReduceMotion()
    if (plan.status != AidenBotPlanStatus.PENDING && plan.status != AidenBotPlanStatus.ACTIVE) {
        Text(
            pluralStringResource(
                R.plurals.cards_plan_ended,
                plan.steps.size,
                plan.completedSteps,
                plan.steps.size
            ),
            style = MaterialTheme.typography.bodySmall,
            color = palette.secondary
        )
        return
    }
    var detailsShown by remember(plan.planId) { mutableStateOf(false) }
    var now by remember(plan.planId) { mutableStateOf(Instant.now()) }
    LaunchedEffect(plan.planId, plan.status, plan.expiresAt) {
        if (plan.status == AidenBotPlanStatus.ACTIVE) {
            while (true) {
                now = Instant.now()
                delay(60_000)
            }
        }
    }
    Surface(
        color = palette.raised,
        shape = MaterialTheme.shapes.large,
        modifier = Modifier.fillMaxWidth().testTag("bot_session_plan_card")
    ) {
        Column(
            modifier = Modifier
                .padding(16.dp)
                .animateContentSize(AidenMotion.spatial(reduceMotion)),
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(max = 240.dp)
                    .verticalScroll(rememberScrollState())
                    .focusable(),
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Text(
                    text = plan.from?.let { stringResource(R.string.cards_plan_from, it, botName) }
                        ?: stringResource(R.string.cards_plan_default_title, botName),
                    style = MaterialTheme.typography.labelSmall,
                    color = palette.secondary
                )
                Text(
                    text = plan.title,
                    style = MaterialTheme.typography.titleSmall,
                    color = palette.foreground,
                    modifier = Modifier.semantics { heading() }
                )
                Text(plan.why, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                if (plan.status == AidenBotPlanStatus.ACTIVE) {
                    val minutes = plan.expiry?.let {
                        ceil((it.toEpochMilli() - now.toEpochMilli()) / 60_000.0).toInt().coerceAtLeast(0)
                    }
                    Text(
                        text = if (minutes != null) {
                            stringResource(R.string.cards_plan_active_until, minutes)
                        } else {
                            stringResource(R.string.cards_plan_active)
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                }
                plan.steps.forEachIndexed { index, step ->
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.Top
                    ) {
                        if (plan.status == AidenBotPlanStatus.PENDING) {
                            Text("${index + 1}.", color = palette.foreground)
                        } else {
                            val statusLabel = stringResource(
                                when (step.status) {
                                    AidenBotPlanStepStatus.DONE -> R.string.cards_plan_step_done
                                    AidenBotPlanStepStatus.SKIPPED -> R.string.cards_plan_step_skipped
                                    AidenBotPlanStepStatus.PENDING -> R.string.cards_plan_step_pending
                                }
                            )
                            Icon(
                                when (step.status) {
                                    AidenBotPlanStepStatus.DONE -> Icons.Outlined.CheckCircle
                                    AidenBotPlanStepStatus.SKIPPED -> Icons.Outlined.RemoveCircleOutline
                                    AidenBotPlanStepStatus.PENDING -> Icons.Outlined.RadioButtonUnchecked
                                },
                                contentDescription = statusLabel,
                                tint = when (step.status) {
                                    AidenBotPlanStepStatus.DONE -> palette.successText
                                    AidenBotPlanStepStatus.SKIPPED, AidenBotPlanStepStatus.PENDING -> palette.secondary
                                }
                            )
                        }
                        Text(step.text, style = MaterialTheme.typography.bodyMedium, color = palette.foreground)
                    }
                }
                plan.items.forEach { item ->
                    Text(item.line, style = MaterialTheme.typography.bodySmall, color = palette.foreground)
                    if (plan.status == AidenBotPlanStatus.ACTIVE && item.used != null && item.max != null) {
                        Text(
                            pluralStringResource(R.plurals.cards_plan_used, item.max, item.used, item.max),
                            style = MaterialTheme.typography.labelSmall,
                            color = palette.secondary
                        )
                    }
                    if (detailsShown) {
                        item.details.forEach {
                            Text(it, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                        }
                    }
                }
            }
            error?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.dangerText,
                    modifier = Modifier
                        .testTag("bot_plan_error")
                        .semantics { liveRegion = LiveRegionMode.Polite }
                )
            }
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                if (plan.status == AidenBotPlanStatus.PENDING) {
                    AidenPrimaryButton(
                        text = stringResource(R.string.cards_plan_approve),
                        enabled = canAnswer,
                        onClick = {
                            haptics.success()
                            onRespond(AidenBotPlanDecision.APPROVE)
                        },
                        modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                    )
                    AidenTonalButton(
                        text = stringResource(R.string.cards_plan_not_now),
                        enabled = canAnswer,
                        onClick = {
                            haptics.warning()
                            onRespond(AidenBotPlanDecision.NOT_NOW)
                        },
                        modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                    )
                } else {
                    AidenTonalButton(
                        text = stringResource(R.string.cards_plan_stop),
                        enabled = canAnswer,
                        onClick = {
                            haptics.warning()
                            onRespond(AidenBotPlanDecision.STOP)
                        },
                        modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                    )
                }
                val disclosureState = stringResource(
                    if (detailsShown) R.string.cards_state_expanded else R.string.cards_state_collapsed
                )
                AidenTonalButton(
                    text = stringResource(
                        if (detailsShown) R.string.cards_plan_hide_details else R.string.cards_plan_show_details
                    ),
                    onClick = {
                        haptics.selection()
                        detailsShown = !detailsShown
                    },
                    modifier = Modifier
                        .heightIn(min = AidenUi.MinimumTouchTarget)
                        .semantics { stateDescription = disclosureState }
                )
            }
        }
    }
}
