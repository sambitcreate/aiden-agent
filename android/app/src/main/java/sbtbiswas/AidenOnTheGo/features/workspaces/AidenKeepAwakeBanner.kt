package sbtbiswas.AidenOnTheGo.features.workspaces

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsSwitchRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme

/** A disabled reason for the keep-awake switch, or null when it may be changed. */
@Composable
fun aidenKeepAwakeDisabledReason(isOnline: Boolean, canChange: Boolean): String? = when {
    !isOnline -> stringResource(R.string.keep_awake_not_connected)
    !canChange -> stringResource(R.string.keep_awake_read_only)
    else -> null
}

/**
 * The "Keep awake while Aiden works" switch, matching the iOS Computer page
 * row. It shows a loading placeholder while the first read runs, flips at once
 * when the computer supports keep-awake, and carries the explanatory footer
 * plus any error or active status copy.
 */
@Composable
fun AidenKeepAwakeRow(
    state: AidenKeepAwakeState,
    onEnabledChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    disabledReason: String? = null
) {
    if (!state.showsRow) return
    val palette = AidenTheme.palette
    val footerBase = stringResource(R.string.keep_awake_footer)
    val activeCopy = stringResource(R.string.keep_awake_active)
    val footer = buildString {
        append(footerBase)
        val error = state.errorMessage
        if (error != null) {
            append(' ').append(error)
        } else if (state.isHoldingAwake) {
            append(' ').append(activeCopy)
        }
    }
    Column(modifier = modifier.fillMaxWidth()) {
        AidenSettingsSwitchRow(
            headline = stringResource(R.string.keep_awake_title),
            checked = state.isOn,
            onCheckedChange = onEnabledChange,
            supporting = disabledReason,
            enabled = enabled && !state.isSaving
        )
        Text(
            text = footer,
            style = MaterialTheme.typography.bodySmall,
            color = if (state.errorMessage != null) palette.dangerText else palette.secondary,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp)
        )
    }
}

/** A compact status chip for a computer that can hold itself awake. */
@Composable
fun AidenKeepAwakeStatusChip(
    state: AidenKeepAwakeState,
    modifier: Modifier = Modifier
) {
    if (!state.showsRow) return
    val palette = AidenTheme.palette
    val isOn = state.isOn == true
    val label = when {
        state.isOn == null -> stringResource(R.string.keep_awake_chip_loading)
        state.isHoldingAwake -> stringResource(R.string.keep_awake_chip_active)
        isOn -> stringResource(R.string.keep_awake_chip_enabled)
        else -> stringResource(R.string.keep_awake_chip_off)
    }
    val tone = when {
        state.isHoldingAwake -> palette.success
        isOn -> palette.accent
        else -> palette.secondary
    }
    val textTone = when {
        state.isHoldingAwake -> palette.successText
        isOn -> palette.accentText
        else -> palette.secondary
    }
    val stateLabel = stringResource(R.string.keep_awake_state_cd)
    Surface(
        shape = CircleShape,
        color = tone.copy(alpha = 0.12f),
        modifier = modifier.semantics { contentDescription = "$stateLabel: $label" }
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(8.dp)
                    .background(if (state.isHoldingAwake) palette.success else tone, CircleShape)
            )
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                color = textTone
            )
        }
    }
}

/** Compact status chip plus the reusable keep-awake switch for a computer page. */
@Composable
fun AidenKeepAwakeBanner(
    state: AidenKeepAwakeState,
    onEnabledChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    disabledReason: String? = null
) {
    if (!state.showsRow) return
    Column(modifier = modifier.fillMaxWidth()) {
        AidenKeepAwakeStatusChip(
            state = state,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp)
        )
        AidenKeepAwakeRow(
            state = state,
            onEnabledChange = onEnabledChange,
            enabled = enabled,
            disabledReason = disabledReason
        )
    }
}
