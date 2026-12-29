package sbtbiswas.AidenOnTheGo.features.bots

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.chat.AidenApprovalCardContent
import sbtbiswas.AidenOnTheGo.features.chat.AidenTypedApprovalCardContent
import sbtbiswas.AidenOnTheGo.models.AidenApprovalDecision
import sbtbiswas.AidenOnTheGo.models.AidenApprovalScope
import sbtbiswas.AidenOnTheGo.models.AidenBotApproval
import sbtbiswas.AidenOnTheGo.models.AidenPendingApproval
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import java.time.Instant

const val AIDEN_BOT_APPROVAL_CARD_TAG = "bot_session_approval_card"

/**
 * The workspace chat's approval presentation for a Bot's waiting tool approval: a Bot
 * approval has no deadline; Remote 57 offers a separate host-granted Always action, and Allow is absent when it can only be
 * denied from a phone.
 */
fun aidenBotPendingApproval(approval: AidenBotApproval): AidenPendingApproval = AidenPendingApproval(
    id = approval.waitId,
    summary = approval.summary,
    toolName = approval.toolName,
    expiresAt = Instant.MAX,
    canRespond = true,
    hasRequiredWriteCapability = true,
    hostCanAllow = approval.canAllow,
    canAllow = approval.canAllow,
    scopes = listOf(AidenApprovalScope.ONCE),
    card = approval.card
)

@Composable
fun AidenBotApprovalCard(
    approval: AidenBotApproval,
    enabled: Boolean,
    onRespond: (AidenApprovalDecision) -> Unit,
    botName: String = "Bot",
    allowedSupported: Boolean = false,
    onAlways: () -> Unit = {},
    /** Revision 61: a typed card's button, which carries its own scope (Always included). */
    onCardRespond: (AidenApprovalDecision, AidenApprovalScope) -> Unit = { decision, _ -> onRespond(decision) }
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    Surface(
        color = palette.raised,
        shape = RoundedCornerShape(24.dp),
        modifier = Modifier.fillMaxWidth().testTag(AIDEN_BOT_APPROVAL_CARD_TAG)
    ) {
        approval.card?.let { card ->
            // The typed card carries its own Always button and count note (only a
            // `bot:allowed` holder is sent them), so it replaces the older Always row.
            AidenTypedApprovalCardContent(
                card = card,
                resetKey = approval.waitId,
                enabled = enabled,
                canRespond = true,
                onRespond = { button -> onCardRespond(button.decision, button.effectiveScope) },
                modifier = Modifier.padding(16.dp)
            )
            return@Surface
        }
        Column {
            val alwaysCount = approval.alwaysCount
            if (allowedSupported && alwaysCount != null) {
                Text(
                    pluralStringResource(R.plurals.cards_allowed_count, alwaysCount, alwaysCount),
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 16.dp)
                )
                TextButton(
                    enabled = enabled,
                    onClick = {
                        haptics.success()
                        onAlways()
                    },
                    modifier = Modifier
                        .heightIn(min = AidenUi.MinimumTouchTarget)
                        .padding(horizontal = 8.dp)
                ) {
                    Text(stringResource(R.string.cards_always_allow_bot, botName))
                }
            }
            AidenApprovalCardContent(
                approval = aidenBotPendingApproval(approval),
                enabled = enabled,
                onRespond = { decision, _ -> onRespond(decision) },
                modifier = Modifier.padding(16.dp)
            )
        }
    }
}
