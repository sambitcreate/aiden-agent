package sbtbiswas.AidenOnTheGo.features.remote

import androidx.annotation.StringRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Check
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineArt
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenFilledButtonColors
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress

/** Where the phone's camera stands on the Add Computer page. */
enum class AidenPairingCamera { STARTING, SCANNING, DENIED, UNAVAILABLE }

/** The line under the scan viewfinder. */
enum class AidenPairingCaption(@param:StringRes val textRes: Int) {
    POINT_AT_CODE(R.string.pairing_caption_point_at_code),
    CONNECTING(R.string.pairing_caption_connecting),
    CAMERA_OFF(R.string.pairing_caption_camera_off),
    NO_CAMERA(R.string.pairing_caption_no_camera)
}

/**
 * What the Add Computer page shows, worked out from its state so the page only lays it
 * out: the camera first, then computers nearby, then the address and code fields, which
 * stay folded behind one button until something calls for them. Ported from iOS
 * `Features/Remote/AidenAddComputerLayout.swift`.
 */
data class AidenAddComputerLayout(
    val viewfinderScans: Boolean,
    val caption: AidenPairingCaption,
    val offersCameraSettings: Boolean,
    val showsManualEntry: Boolean
) {
    companion object {
        fun resolve(
            camera: AidenPairingCamera,
            isPairing: Boolean,
            openedManualEntry: Boolean,
            pickedNearby: Boolean,
            hasTypedEntry: Boolean,
            hasEntryError: Boolean,
            pairingFailed: Boolean
        ): AidenAddComputerLayout {
            val caption = if (isPairing) {
                AidenPairingCaption.CONNECTING
            } else {
                when (camera) {
                    AidenPairingCamera.STARTING, AidenPairingCamera.SCANNING -> AidenPairingCaption.POINT_AT_CODE
                    AidenPairingCamera.DENIED -> AidenPairingCaption.CAMERA_OFF
                    AidenPairingCamera.UNAVAILABLE -> AidenPairingCaption.NO_CAMERA
                }
            }
            // Once the fields hold anything the person needs to see or finish, they stay
            // open; folding them away would hide the text or the reason.
            val showsManualEntry = openedManualEntry || pickedNearby || hasTypedEntry || hasEntryError || pairingFailed
            return AidenAddComputerLayout(
                viewfinderScans = camera == AidenPairingCamera.SCANNING && !isPairing,
                caption = caption,
                offersCameraSettings = camera == AidenPairingCamera.DENIED && !isPairing,
                showsManualEntry = showsManualEntry
            )
        }
    }
}

/** Compact display form for a discovered endpoint (`host:port`), as iOS shows it. */
internal fun compactPairingAddress(endpoint: String): String {
    var value = endpoint
    if (value.startsWith("https://")) value = value.removePrefix("https://")
    if (value.endsWith("/api/aiden/v1")) value = value.removeSuffix("/api/aiden/v1")
    return value
}

/**
 * A computer found on this Wi-Fi: machine pixel art, name, compact address, a host badge,
 * and a tap target that fills in its address. The selected computer carries a check.
 */
@Composable
fun AidenNearbyComputerRow(
    name: String,
    endpoint: String,
    selected: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    kind: AidenMachineKind = AidenMachineKind.inferredFromDisplayName(name),
    finish: AidenMachineFinish = AidenMachineFinish.BLUE
) {
    val palette = AidenTheme.palette
    val selectedLabel = stringResource(R.string.state_selected)
    val badge = stringResource(R.string.pairing_nearby_badge)
    val interaction = remember { MutableInteractionSource() }
    Row(
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 60.dp)
            .tactilePress(interaction, targetScale = 0.99f)
            .clickable(
                enabled = enabled,
                role = Role.Button,
                interactionSource = interaction,
                indication = ripple(),
                onClick = onClick
            )
            .semantics { if (selected) stateDescription = selectedLabel }
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Surface(
            shape = MaterialTheme.shapes.medium,
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
            modifier = Modifier.size(40.dp)
        ) {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                AidenMachineArt(
                    kind = kind,
                    finish = finish,
                    modifier = Modifier.size(30.dp)
                )
            }
        }
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            Text(
                text = name,
                style = MaterialTheme.typography.bodyLarge,
                fontWeight = FontWeight.Medium,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            Text(
                text = compactPairingAddress(endpoint),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
        Surface(
            shape = MaterialTheme.shapes.small,
            color = palette.accent.copy(alpha = 0.12f)
        ) {
            Text(
                text = badge,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                maxLines = 1,
                modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp)
            )
        }
        Icon(
            imageVector = if (selected) Icons.Default.Check else Icons.AutoMirrored.Filled.KeyboardArrowRight,
            contentDescription = null,
            tint = if (selected) palette.accent else palette.secondary.copy(alpha = 0.75f),
            modifier = Modifier.size(20.dp)
        )
    }
}

/**
 * Bordered rounded input for pairing forms: raised fill, crisp 1dp unfocused / 1.5dp
 * focused border, readable placeholder, external label and helper copy.
 */
@Composable
fun AidenPairingTextField(
    label: String,
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    modifier: Modifier = Modifier,
    helperText: String? = null,
    enabled: Boolean = true,
    isError: Boolean = false,
    singleLine: Boolean = true,
    minLines: Int = 1,
    textStyle: TextStyle? = null,
    keyboardOptions: KeyboardOptions = KeyboardOptions.Default,
    keyboardActions: KeyboardActions = KeyboardActions.Default
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    var focused by remember { mutableStateOf(false) }
    val shape = MaterialTheme.shapes.medium
    val borderColor by animateColorAsState(
        targetValue = when {
            isError -> palette.dangerText
            focused -> palette.accent
            else -> palette.foreground.copy(alpha = if (palette.isDark) 0.28f else 0.22f)
        },
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "pairing_field_border"
    )
    val borderWidth = if (focused) 1.5.dp else 1.dp
    val resolvedTextStyle = textStyle ?: MaterialTheme.typography.bodyLarge
    Column(
        modifier = modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelLarge,
            fontWeight = FontWeight.SemiBold,
            color = if (isError) palette.dangerText else palette.foreground
        )
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            enabled = enabled,
            singleLine = singleLine,
            minLines = minLines,
            maxLines = if (singleLine) 1 else 8,
            textStyle = resolvedTextStyle.copy(
                color = if (enabled) palette.foreground else palette.secondary.copy(alpha = 0.7f)
            ),
            cursorBrush = SolidColor(palette.accent),
            keyboardOptions = keyboardOptions,
            keyboardActions = keyboardActions,
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 52.dp)
                .onFocusChanged { focused = it.isFocused }
                .semantics { contentDescription = label },
            decorationBox = { innerTextField ->
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 52.dp)
                        .clip(shape)
                        .background(if (enabled) palette.raised else MaterialTheme.colorScheme.surfaceContainerLow)
                        .border(borderWidth, borderColor, shape)
                        .padding(horizontal = 14.dp, vertical = 13.dp),
                    contentAlignment = if (singleLine) Alignment.CenterStart else Alignment.TopStart
                ) {
                    if (value.isEmpty()) {
                        Text(
                            text = placeholder,
                            style = resolvedTextStyle,
                            color = palette.secondary,
                            maxLines = if (singleLine) 1 else 3,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                    innerTextField()
                }
            }
        )
        if (helperText != null) {
            Text(
                text = helperText,
                style = MaterialTheme.typography.bodySmall,
                color = if (isError) palette.dangerText else palette.secondary
            )
        }
    }
}

/**
 * Calm unpaired empty-state card: a machine illustration, "Add your computer", and one
 * clear action. Shared by first-run pairing surfaces and the Home screen.
 */
@Composable
fun AidenUnpairedComputerCard(
    onAddComputer: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    Surface(
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        modifier = modifier.fillMaxWidth()
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 24.dp, vertical = 28.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(76.dp)
                    .clip(MaterialTheme.shapes.large)
                    .background(palette.accent.copy(alpha = 0.10f)),
                contentAlignment = Alignment.Center
            ) {
                AidenMachineArt(
                    kind = AidenMachineKind.MACBOOK,
                    finish = AidenMachineFinish.BLUE,
                    modifier = Modifier.size(56.dp)
                )
            }
            Text(
                text = stringResource(R.string.pairing_unpaired_title),
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                textAlign = TextAlign.Center
            )
            Text(
                text = stringResource(R.string.pairing_unpaired_body),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary,
                textAlign = TextAlign.Center
            )
            Button(
                onClick = onAddComputer,
                interactionSource = interaction,
                colors = aidenFilledButtonColors(),
                shape = AidenShape.Button,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 4.dp)
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .tactilePress(interaction)
            ) {
                Text(
                    text = stringResource(R.string.pairing_unpaired_action),
                    fontWeight = FontWeight.SemiBold
                )
            }
        }
    }
}
