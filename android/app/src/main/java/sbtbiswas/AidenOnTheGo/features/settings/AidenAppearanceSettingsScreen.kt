package sbtbiswas.AidenOnTheGo.features.settings

import android.os.Build
import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.outlined.Animation
import androidx.compose.material.icons.outlined.Build
import androidx.compose.material.icons.outlined.Lock
import androidx.compose.material.icons.outlined.Vibration
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceConfig
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceMode
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceStore
import sbtbiswas.AidenOnTheGo.config.AidenAuroraLevel
import sbtbiswas.AidenOnTheGo.config.AidenFontSize
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferences
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferencesStore
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSectionLabel
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSegmentedPillRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenPresetPalette
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenUsesDarkColors
import sbtbiswas.AidenOnTheGo.ui.theme.rememberIsPowerSaveMode
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import kotlin.math.roundToInt

private val ModePillOrder = listOf(
    AidenAppearanceMode.LIGHT,
    AidenAppearanceMode.DARK,
    AidenAppearanceMode.SYSTEM
)

/**
 * Appearance: floating mode pill, borderless swatch discs, Lock Screen excerpts, ambient
 * background controls, local Home greeting name, text size, contrast, and motion.
 */
@Composable
fun AidenAppearanceSettingsScreen(
    appearanceStore: AidenAppearanceStore,
    onNavigateBack: () -> Unit,
    /** Revision 61: the paired Mac offers the new Bot UX, so Show tool activity applies. */
    showsToolActivity: Boolean = false,
    notificationPreferencesStore: AidenNotificationPreferencesStore? = null
) {
    val config = AidenTheme.config
    val haptics = LocalAidenHaptics.current
    val powerSaveMode = rememberIsPowerSaveMode()
    val notificationPrefs = notificationPreferencesStore?.preferences?.collectAsStateWithLifecycle()?.value
    var localExcerpts by remember { mutableStateOf(AidenNotificationPreferences().replyTextOnLockScreen) }
    val lockScreenExcerpts = notificationPrefs?.replyTextOnLockScreen ?: localExcerpts

    AidenSettingsScaffold(
        title = stringResource(R.string.settings_appearance),
        onNavigateBack = onNavigateBack
    ) {
        item(key = "mode") {
            val modeLabel = stringResource(R.string.appearance_group_mode)
            val modeDescription = stringResource(R.string.appearance_mode_description)
            AidenSegmentedPillRow(
                options = ModePillOrder,
                selected = config.mode,
                onSelect = { mode ->
                    haptics.selection()
                    appearanceStore.updateMode(mode)
                },
                label = { it.title },
                segmentContentDescription = { String.format(modeDescription, it.title) },
                modifier = Modifier
                    .aidenReadableWidth()
                    .semantics { contentDescription = modeLabel }
            )
        }
        item(key = "theme") {
            AidenSettingsGroup(title = stringResource(R.string.appearance_group_theme)) {
                row(dividerInset = 0.dp) {
                    AidenThemeTileGrid(
                        selected = config.preset,
                        onSelect = { preset ->
                            haptics.selection()
                            appearanceStore.updatePreset(preset)
                        },
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 16.dp)
                    )
                }
            }
        }
        item(key = "lock-screen-excerpts") {
            AidenSettingsGroup(
                title = null,
                footer = stringResource(R.string.appearance_lock_screen_excerpts_footer)
            ) {
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.appearance_lock_screen_excerpts),
                        checked = lockScreenExcerpts,
                        leadingIcon = Icons.Outlined.Lock,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            if (notificationPreferencesStore != null) {
                                notificationPreferencesStore.update { it.copy(replyTextOnLockScreen = enabled) }
                            } else {
                                localExcerpts = enabled
                            }
                        }
                    )
                }
            }
        }
        item(key = "ambient") {
            val auroraTitle = stringResource(R.string.appearance_group_ambient)
            val auroraControlLabel = stringResource(R.string.appearance_aurora)
            val auroraDescription = stringResource(R.string.appearance_aurora_level_description)
            val baseFooter = stringResource(R.string.appearance_aurora_supporting)
            val powerSaveSuffix = stringResource(
                if (powerSaveMode) R.string.appearance_aurora_battery_saver_active
                else R.string.appearance_aurora_battery_saver_off
            )
            Column(
                modifier = Modifier.aidenReadableWidth(),
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                AidenSectionLabel(
                    text = auroraTitle,
                    modifier = Modifier
                        .padding(horizontal = AidenSettingsDefaults.Gutter)
                        .semantics { heading() }
                )
                AidenSegmentedPillRow(
                    options = AidenAuroraLevel.entries,
                    selected = config.auroraLevel,
                    onSelect = { level ->
                        haptics.selection()
                        appearanceStore.updateAuroraLevel(level)
                    },
                    label = { it.title },
                    segmentContentDescription = { String.format(auroraDescription, it.title) },
                    modifier = Modifier.semantics { contentDescription = auroraControlLabel }
                )
                AidenSettingsGroup(
                    title = null,
                    footer = "$baseFooter $powerSaveSuffix"
                ) {
                    row {
                        AidenSettingsSwitchRow(
                            headline = stringResource(R.string.appearance_aurora_follow_activity),
                            supporting = if (config.auroraLevel == AidenAuroraLevel.OFF) {
                                stringResource(R.string.appearance_aurora_follow_activity_disabled)
                            } else {
                                null
                            },
                            checked = config.auroraFollowsActivity,
                            enabled = config.auroraLevel != AidenAuroraLevel.OFF,
                            onCheckedChange = { follows ->
                                haptics.selection()
                                appearanceStore.updateAuroraFollowsActivity(follows)
                            }
                        )
                    }
                }
            }
        }
        item(key = "home-greeting") {
            AidenHomeGreetingNameSection(
                storedName = config.homeGreetingName,
                onNameChange = appearanceStore::updateHomeGreetingName
            )
        }
        item(key = "text-size") {
            AidenSettingsGroup(title = stringResource(R.string.appearance_group_text_size), selectableGroup = true) {
                AidenFontSize.entries.forEach { size ->
                    row(dividerInset = AidenSettingsDefaults.DividerInsetWithIcon) {
                        AidenSettingsRadioRow(
                            headline = size.title,
                            selected = config.fontSize == size,
                            onClick = {
                                haptics.selection()
                                appearanceStore.updateFontSize(size)
                            }
                        )
                    }
                }
            }
        }
        item(key = "contrast") {
            AidenSettingsGroup(
                title = stringResource(R.string.appearance_group_contrast),
                footer = stringResource(R.string.appearance_contrast_footer)
            ) {
                row(dividerInset = 0.dp) {
                    AidenContrastSlider(
                        value = config.contrast,
                        onValueChange = appearanceStore::updateContrast,
                        onValueChangeFinished = haptics::selection
                    )
                }
            }
        }
        if (showsToolActivity) {
            item(key = "chat") {
                AidenSettingsGroup(
                    title = stringResource(R.string.appearance_group_chat),
                    footer = stringResource(R.string.appearance_show_tool_activity_footer)
                ) {
                    row {
                        AidenSettingsSwitchRow(
                            headline = stringResource(R.string.appearance_show_tool_activity),
                            checked = config.showToolActivity,
                            leadingIcon = Icons.Outlined.Build,
                            onCheckedChange = { show ->
                                haptics.selection()
                                appearanceStore.updateShowToolActivity(show)
                            }
                        )
                    }
                }
            }
        }
        item(key = "diff-markers") {
            AidenSettingsGroup(title = stringResource(R.string.appearance_group_diff_markers)) {
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.appearance_diff_markers_symbols),
                        supporting = stringResource(R.string.appearance_diff_markers_symbols_supporting),
                        checked = config.diffMarkersSymbols,
                        onCheckedChange = { symbols ->
                            haptics.selection()
                            appearanceStore.updateDiffMarkersSymbols(symbols)
                        }
                    )
                }
            }
        }
        item(key = "motion") {
            AidenSettingsGroup(title = stringResource(R.string.appearance_group_motion)) {
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.appearance_haptics),
                        supporting = stringResource(R.string.appearance_haptics_supporting),
                        checked = config.hapticsEnabled,
                        leadingIcon = Icons.Outlined.Vibration,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            appearanceStore.updateHapticsEnabled(enabled)
                        }
                    )
                }
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.appearance_reduce_motion),
                        supporting = stringResource(R.string.appearance_reduce_motion_supporting),
                        checked = config.reduceMotion,
                        leadingIcon = Icons.Outlined.Animation,
                        onCheckedChange = { reduce ->
                            haptics.selection()
                            appearanceStore.updateReduceMotion(reduce)
                        }
                    )
                }
            }
        }
    }
}

/** Local-only Home greeting name input capped at 40 characters. */
@Composable
private fun AidenHomeGreetingNameSection(
    storedName: String,
    onNameChange: (String) -> Unit
) {
    val palette = AidenTheme.palette
    var draft by remember { mutableStateOf(storedName) }
    LaunchedEffect(storedName) {
        if (AidenAppearanceConfig.normalizeHomeGreetingName(draft) != storedName) {
            draft = storedName
        }
    }
    AidenSettingsGroup(
        title = stringResource(R.string.appearance_group_home),
        footer = stringResource(R.string.appearance_home_greeting_footer)
    ) {
        row(dividerInset = 0.dp) {
            OutlinedTextField(
                value = draft,
                onValueChange = { raw ->
                    val singleLine = raw.replace("\n", " ").take(AidenAppearanceConfig.HOME_GREETING_NAME_MAX_LENGTH)
                    draft = singleLine
                    onNameChange(singleLine)
                },
                label = { Text(stringResource(R.string.appearance_home_greeting_label)) },
                placeholder = { Text(stringResource(R.string.appearance_home_greeting_placeholder)) },
                singleLine = true,
                keyboardOptions = KeyboardOptions(
                    capitalization = KeyboardCapitalization.Words,
                    imeAction = ImeAction.Done
                ),
                supportingText = {
                    Text(
                        "${draft.trim().length}/${AidenAppearanceConfig.HOME_GREETING_NAME_MAX_LENGTH}",
                        color = palette.secondary
                    )
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 12.dp)
            )
        }
    }
}

/** Contrast slider with a live percentage value and accessible description. */
@Composable
private fun AidenContrastSlider(
    value: Int,
    onValueChange: (Int) -> Unit,
    onValueChangeFinished: () -> Unit
) {
    val palette = AidenTheme.palette
    val label = stringResource(R.string.appearance_contrast)
    val valueDescription = stringResource(R.string.appearance_contrast_description, value)
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 12.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.bodyLarge,
                color = palette.foreground
            )
            Text(
                text = stringResource(R.string.appearance_contrast_value, value),
                style = MaterialTheme.typography.labelLarge,
                color = palette.secondary
            )
        }
        Slider(
            value = value.toFloat(),
            onValueChange = { raw -> onValueChange(raw.roundToInt().coerceIn(0, 100)) },
            valueRange = 0f..100f,
            onValueChangeFinished = onValueChangeFinished,
            modifier = Modifier
                .fillMaxWidth()
                .semantics {
                    contentDescription = label
                    stateDescription = valueDescription
                }
        )
    }
}

/**
 * Borderless circular swatch disc matching iOS `AidenSwatch`: outer palette wash circle,
 * inner accent dot, and centered check badge when selected — never a border.
 */
@Composable
internal fun AidenSwatch(
    washColor: androidx.compose.ui.graphics.Color,
    dotColor: androidx.compose.ui.graphics.Color,
    selected: Boolean,
    modifier: Modifier = Modifier,
    size: Dp = 44.dp
) {
    val palette = AidenTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .size(size)
            .clip(CircleShape)
            .background(washColor)
    ) {
        Box(
            modifier = Modifier
                .size(size * 0.48f)
                .clip(CircleShape)
                .background(dotColor)
        )
        if (selected) {
            Surface(
                color = palette.accentFill.fill,
                contentColor = palette.accentFill.content,
                shape = CircleShape,
                modifier = Modifier.size(size * 0.48f)
            ) {
                Icon(
                    imageVector = Icons.Default.Check,
                    contentDescription = null,
                    modifier = Modifier.padding(3.dp)
                )
            }
        }
    }
}

/**
 * Theme presets this device can show as borderless circular swatches (5 per row at standard
 * text size, 3 per row at large text sizes). Dynamic color appears on Android 12+.
 */
@Composable
internal fun AidenThemeTileGrid(
    selected: AidenThemePresetID,
    onSelect: (AidenThemePresetID) -> Unit,
    modifier: Modifier = Modifier,
    presets: List<AidenThemePresetID> = AidenThemePresetID.available(Build.VERSION.SDK_INT)
) {
    val fontScale = LocalDensity.current.fontScale
    val columns = when {
        presets.size <= 3 -> presets.size.coerceAtLeast(1)
        fontScale >= 1.3f -> 3
        else -> 5
    }
    Column(
        modifier = modifier.selectableGroup(),
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        presets.chunked(columns).forEach { rowPresets ->
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                rowPresets.forEach { preset ->
                    AidenThemeSwatchTile(
                        preset = preset,
                        selected = selected == preset,
                        onClick = { if (selected != preset) onSelect(preset) },
                        modifier = Modifier.weight(1f)
                    )
                }
                repeat(columns - rowPresets.size) { Spacer(Modifier.weight(1f)) }
            }
        }
    }
}

/**
 * One theme swatch choice. Announced as a single RadioButton named by its theme title;
 * selection is communicated via the check badge and bold label, never a border.
 */
@Composable
private fun AidenThemeSwatchTile(
    preset: AidenThemePresetID,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val previewDark = aidenUsesDarkColors(AidenTheme.config.mode)
    val preview = aidenPresetPalette(preset, previewDark)
    val interaction = remember { MutableInteractionSource() }
    Column(
        modifier = modifier
            .clip(MaterialTheme.shapes.medium)
            .selectable(
                selected = selected,
                role = Role.RadioButton,
                interactionSource = interaction,
                indication = ripple(),
                onClick = onClick
            )
            .clearAndSetSemantics {
                contentDescription = preset.title
                this.selected = selected
                role = Role.RadioButton
                onClick { onClick(); true }
            }
            .padding(vertical = 4.dp),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        AidenSwatch(
            washColor = preview.sidebar,
            dotColor = preview.accent,
            selected = selected,
            modifier = Modifier.tactilePress(interaction)
        )
        Spacer(Modifier.height(6.dp))
        Text(
            text = preset.title,
            style = MaterialTheme.typography.labelMedium,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            color = if (selected) palette.foreground else palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
    }
}
