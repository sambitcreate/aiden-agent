package sbtbiswas.AidenOnTheGo.features.livevoice

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.GraphicEq
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress

/**
 * Where a Live call may go right now: the phone must be online, the installation must hold the
 * negotiated `live:voice` grant, and (once `/server` has answered) the computer must still offer
 * and grant the capability. Mirrors iOS `AidenLiveVoiceTarget.picked`.
 */
fun aidenCanOfferLiveVoice(
    installation: AidenInstallation?,
    server: AidenServer?,
    isOnline: Boolean
): Boolean {
    if (!isOnline) return false
    if (installation == null) return false
    if (!installation.hasNegotiatedAccess(AidenRemoteCapability.LIVE_VOICE)) return false
    if (server != null) {
        if (!server.capabilities.contains(AidenRemoteCapability.LIVE_VOICE)) return false
        if (server.serverCapabilities?.contains(AidenRemoteCapability.LIVE_VOICE) != true) return false
    }
    return true
}

/**
 * Compact Live entry pill for Home, Chat and Bot Chat headers. A tonal accent fill with
 * `palette.accentText` keeps WCAG AA contrast on both canvas and raised grounds, and the pill
 * carries a 48dp touch target, ripple, tactile press and a visible focus ring.
 */
@Composable
fun AidenLiveVoiceEntryPill(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    machineName: String? = null,
    enabled: Boolean = true
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = CircleShape
    val label = stringResource(R.string.live_voice_entry_label)
    val machine = machineName?.trim()?.takeIf { it.isNotEmpty() }
    val description = if (machine == null) {
        stringResource(R.string.live_voice_entry_cd)
    } else {
        stringResource(R.string.live_voice_entry_cd_machine, machine)
    }
    val contentColor = if (enabled) palette.accentText else palette.secondary
    val fill = palette.accent.copy(alpha = if (enabled) 0.12f else 0.06f)

    Box(
        modifier = modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .clip(shape)
            .background(fill)
            .tactilePress(interaction, targetScale = 0.97f)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, shape) else Modifier)
            .clickable(
                enabled = enabled,
                role = Role.Button,
                interactionSource = interaction,
                indication = ripple(),
                onClick = {
                    haptics.selection()
                    onClick()
                }
            )
            .semantics {
                role = Role.Button
                contentDescription = description
            }
            .padding(horizontal = 14.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center
    ) {
        Row(
            modifier = Modifier.clearAndSetSemantics {},
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            Icon(
                imageVector = Icons.Outlined.GraphicEq,
                contentDescription = null,
                tint = contentColor,
                modifier = Modifier.size(16.dp)
            )
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = contentColor,
                maxLines = 1
            )
        }
    }
}
