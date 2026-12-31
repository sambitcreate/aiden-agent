package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.indication
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.automirrored.filled.FormatListBulleted
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.outlined.Home
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.RadioButton
import androidx.compose.material3.RadioButtonDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.shared.AidenModelPickerSheet
import sbtbiswas.AidenOnTheGo.features.shared.AidenModelRoute
import sbtbiswas.AidenOnTheGo.features.shared.AidenProviderIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenStillBottomSheet
import sbtbiswas.AidenOnTheGo.features.shared.toModelPickerProvider
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderDrag
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderPosition
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderResolver
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderState
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderStopView
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderStrings
import sbtbiswas.AidenOnTheGo.models.AidenChatModelSelection
import sbtbiswas.AidenOnTheGo.models.AidenModel
import sbtbiswas.AidenOnTheGo.models.AidenProvider
import sbtbiswas.AidenOnTheGo.models.AidenProviderArtwork
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import kotlin.math.abs

/** Stable test tags matching iOS accessibility identifiers where the views map one-to-one. */
object AidenAgentSliderTestTags {
    const val ComposerPill = "aiden.composer.agentSlider"
    const val Sheet = "aiden.agentSlider.sheet"
    const val Done = "aiden.agentSlider.done"
    const val Track = "aiden.agentSlider.track"
    const val OtherModels = "aiden.agentSlider.otherModels"
    const val ResetToHome = "aiden.agentSlider.reset"
    const val SettingsLoading = "aiden.settings.agentSlider.loading"
    const val SettingsRetry = "aiden.settings.agentSlider.retry"
    const val SettingsRow = "aiden.settings.agentSlider"

    fun stop(id: String): String = "aiden.agentSlider.stop.$id"

    fun settingsStop(id: String): String = "aiden.settings.agentSlider.stop.$id"
}

@Composable
fun aidenAgentSliderStrings(): AidenAgentSliderStrings = AidenAgentSliderStrings(
    customLabel = stringResource(R.string.agent_slider_custom),
    customValueTemplate = stringResource(R.string.agent_slider_custom_value),
    detailSeparator = " ${stringResource(R.string.agent_slider_detail_separator)} ",
    modelOnComputer = stringResource(R.string.agent_slider_model_on_computer),
    noModelChosen = stringResource(R.string.agent_slider_no_model_chosen),
    modelUnavailable = stringResource(R.string.agent_slider_model_unavailable),
    chooseModel = stringResource(R.string.agent_slider_reason_choose_model),
    signIn = stringResource(R.string.agent_slider_reason_sign_in),
    signInToProviderTemplate = stringResource(R.string.agent_slider_reason_sign_in_provider),
    providerMissing = stringResource(R.string.agent_slider_reason_provider_missing),
    modelMissing = stringResource(R.string.agent_slider_reason_model_missing),
    hidden = stringResource(R.string.agent_slider_reason_hidden),
    computerOnly = stringResource(R.string.agent_slider_reason_computer_only),
    unknownAvailability = stringResource(R.string.agent_slider_reason_unknown),
    effortOff = stringResource(R.string.agent_slider_effort_off),
    effortMinimal = stringResource(R.string.agent_slider_effort_minimal),
    effortLow = stringResource(R.string.agent_slider_effort_low),
    effortMedium = stringResource(R.string.agent_slider_effort_medium),
    effortHigh = stringResource(R.string.agent_slider_effort_high),
    effortXhigh = stringResource(R.string.agent_slider_effort_xhigh),
    effortMax = stringResource(R.string.agent_slider_effort_max)
)

/**
 * The composer's compact Agent Slider pill: the stop's name, or Custom. It opens the slider
 * sheet. TalkBack reads "Agent Slider" and the stop's model/effort value.
 */
@Composable
fun AidenAgentSliderTriggerPill(
    state: AidenAgentSliderUiState,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val strings = aidenAgentSliderStrings()
    val sliderState = state.sliderState(strings) ?: return
    val selection = state.selection
    val provider = state.catalog?.providers?.firstOrNull { it.id == selection?.providerId }
    val model = provider?.models?.firstOrNull { it.id == selection?.modelId }
    AidenAgentSliderPillContent(
        label = sliderState.currentStop?.label ?: strings.customLabel,
        providerId = provider?.id,
        providerLabel = provider?.label,
        artwork = provider?.artwork,
        modelId = model?.id,
        valueText = state.valueText(strings),
        onClick = onClick,
        modifier = modifier
    )
}

@Composable
fun AidenAgentSliderTriggerPill(
    state: AidenAgentSliderState,
    selectedProvider: AidenProvider?,
    selectedModelId: String?,
    customModelLabel: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val strings = aidenAgentSliderStrings()
    val valueText = AidenAgentSliderResolver.valueText(
        state.views,
        state.position,
        customModelLabel,
        strings
    )
    AidenAgentSliderPillContent(
        label = state.currentStop?.label ?: strings.customLabel,
        providerId = selectedProvider?.id,
        providerLabel = selectedProvider?.label,
        artwork = selectedProvider?.artwork,
        modelId = selectedModelId,
        valueText = valueText,
        onClick = onClick,
        modifier = modifier
    )
}

@Composable
private fun AidenAgentSliderPillContent(
    label: String,
    providerId: String?,
    providerLabel: String?,
    artwork: AidenProviderArtwork?,
    modelId: String?,
    valueText: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val labelText = stringResource(R.string.agent_slider_title)
    val opens = stringResource(R.string.agent_slider_opens)
    val pillShape = CircleShape
    Box(
        contentAlignment = Alignment.CenterStart,
        modifier = modifier
            .heightIn(min = AidenComposerMetrics.TouchTarget)
            .clickable(
                interactionSource = interaction,
                indication = null,
                onClickLabel = opens,
                role = Role.Button,
                onClick = {
                    haptics.selection()
                    onClick()
                }
            )
            .testTag(AidenAgentSliderTestTags.ComposerPill)
            .semantics {
                contentDescription = labelText
                stateDescription = valueText
            }
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .heightIn(min = AidenComposerMetrics.ChipVisualHeight)
                .tactilePress(interaction)
                .clip(pillShape)
                .background(palette.foreground.copy(alpha = 0.06f))
                .indication(interaction, ripple(bounded = true))
                .then(
                    if (focused) Modifier.border(BorderStroke(2.dp, palette.focusRing), pillShape)
                    else Modifier
                )
                .padding(start = 10.dp, end = 8.dp, top = 6.dp, bottom = 6.dp)
                .clearAndSetSemantics {}
        ) {
            if (providerId != null) {
                AidenProviderIcon(
                    providerId = providerId,
                    providerLabel = providerLabel.orEmpty(),
                    modelId = modelId,
                    artwork = artwork,
                    size = 16.dp,
                    modifier = Modifier.clearAndSetSemantics {}
                )
                Spacer(Modifier.width(6.dp))
            }
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.Medium,
                color = palette.secondary,
                maxLines = 1,
                modifier = Modifier.weight(1f, fill = false)
            )
            Spacer(Modifier.width(2.dp))
            Icon(
                imageVector = Icons.Default.KeyboardArrowDown,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(15.dp)
            )
        }
    }
}

/**
 * The Agent Slider bottom sheet, matching iOS: stop name, model and effort, the track, Reset
 * to home, Other models, and every stop with why one can't run.
 */
@Composable
fun AidenAgentSliderSheet(
    controller: AidenAgentSliderController,
    modifier: Modifier = Modifier,
    onDismiss: (() -> Unit)? = null,
    defaultModelRoute: AidenModelRoute? = null,
    recentModelRoutes: List<AidenModelRoute> = emptyList()
) {
    val state by controller.state.collectAsStateWithLifecycle()
    val dismiss: () -> Unit = {
        controller.setSheetPresented(false)
        onDismiss?.invoke()
    }
    AidenAgentSliderSheet(
        state = state,
        onSelectStop = { controller.selectStop(it) },
        onStep = { controller.step(it) },
        onResetToHome = { controller.resetToHome() },
        onSelectModel = { provider, model, level -> controller.selectModel(provider.id, model.id, level) },
        onDismiss = dismiss,
        modifier = modifier,
        defaultModelRoute = defaultModelRoute,
        recentModelRoutes = recentModelRoutes
    )
}

/** Shows the sheet only while the controller's presentation flag is on. */
@Composable
fun AidenAgentSliderSheetHost(
    controller: AidenAgentSliderController,
    modifier: Modifier = Modifier,
    defaultModelRoute: AidenModelRoute? = null,
    recentModelRoutes: List<AidenModelRoute> = emptyList()
) {
    val state by controller.state.collectAsStateWithLifecycle()
    if (state.isSheetPresented && state.showsSlider) {
        AidenAgentSliderSheet(
            controller = controller,
            modifier = modifier,
            defaultModelRoute = defaultModelRoute,
            recentModelRoutes = recentModelRoutes
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenAgentSliderSheet(
    state: AidenAgentSliderUiState,
    onSelectStop: (String) -> Unit,
    onStep: (Int) -> Unit,
    onResetToHome: () -> Unit,
    onSelectModel: (AidenProvider, AidenModel, String?) -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    defaultModelRoute: AidenModelRoute? = null,
    recentModelRoutes: List<AidenModelRoute> = emptyList()
) {
    val strings = aidenAgentSliderStrings()
    val sliderState = state.sliderState(strings)
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val haptics = LocalAidenHaptics.current
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val scope = rememberCoroutineScope()
    var showsOtherModels by rememberSaveable { mutableStateOf(false) }
    var levelChoice by remember { mutableStateOf<AidenAgentSliderLevelChoice?>(null) }
    val stopIndex = sliderState?.position?.stopIndex
    var lastStopIndex by remember { mutableStateOf(stopIndex) }
    var hapticModelSelection by remember { mutableStateOf<AidenChatModelSelection?>(null) }

    if (sliderState == null) return

    // One haptic source for every stop change: taps, steps, keys, reset and accessibility actions
    // all land here instead of firing separately in the track and the sheet callbacks.
    LaunchedEffect(stopIndex) {
        if (stopIndex != lastStopIndex) {
            lastStopIndex = stopIndex
            if (hapticModelSelection != state.selection) haptics.selection()
            hapticModelSelection = null
        }
    }

    val closeSheet: () -> Unit = {
        if (reduceMotion) {
            onDismiss()
        } else {
            scope.launch { sheetState.hide() }.invokeOnCompletion {
                if (!sheetState.isVisible) onDismiss()
            }
        }
    }

    val body: @Composable () -> Unit = {
        AidenAgentSliderSheetContent(
            state = state,
            sliderState = sliderState,
            strings = strings,
            valueText = state.valueText(strings),
            onSelectStop = onSelectStop,
            onStep = onStep,
            onResetToHome = onResetToHome,
            onOtherModels = { showsOtherModels = true },
            onDone = closeSheet,
            modifier = modifier
        )
    }

    if (reduceMotion) {
        AidenStillBottomSheet(
            onDismiss = onDismiss,
            containerColor = palette.canvas,
            showsDragHandle = true
        ) { body() }
    } else {
        ModalBottomSheet(
            onDismissRequest = onDismiss,
            sheetState = sheetState,
            containerColor = palette.canvas,
            dragHandle = { BottomSheetDefaults.DragHandle() }
        ) { body() }
    }

    val catalog = state.catalog
    if (showsOtherModels && catalog != null) {
        val providers = remember(catalog) { catalog.visibleProviders.map { it.toModelPickerProvider() } }
        val selection = state.selection
        val selectedRoute = if (selection?.providerId != null && selection.modelId != null) {
            AidenModelRoute(selection.providerId, selection.modelId)
        } else null
        val defaultRoute = defaultModelRoute ?: catalog.defaults.let { defaults ->
            val providerId = defaults["providerId"]
            val modelId = defaults["modelId"]
            if (providerId != null && modelId != null) AidenModelRoute(providerId, modelId) else null
        }
        AidenModelPickerSheet(
            title = stringResource(R.string.agent_slider_other_models_title),
            providers = providers,
            selection = selectedRoute,
            onSelect = { entry ->
                showsOtherModels = false
                val provider = catalog.providers.firstOrNull { it.id == entry.provider.id }
                val model = provider?.models?.firstOrNull { it.id == entry.model.id }
                if (provider != null && model != null) {
                    haptics.selection()
                    if (model.thinkingLevels.orEmpty().isEmpty()) {
                        hapticModelSelection = AidenChatModelSelection(provider.id, model.id, null)
                        onSelectModel(provider, model, null)
                    } else {
                        levelChoice = AidenAgentSliderLevelChoice(provider, model)
                    }
                }
            },
            onDismiss = { showsOtherModels = false },
            defaultRoute = defaultRoute,
            allowsDefault = true,
            recentRoutes = recentModelRoutes
        )
    }

    levelChoice?.let { choice ->
        val levels = choice.model.thinkingLevels.orEmpty()
        val selection = state.selection
        val chosenLevel = if (selection?.providerId == choice.provider.id && selection.modelId == choice.model.id) {
            selection.thinkingLevel?.takeIf { it in levels } ?: choice.model.effectiveThinkingLevel
        } else {
            choice.model.effectiveThinkingLevel
        }
        AidenAgentSliderLevelSheet(
            model = choice.model,
            levels = levels,
            selectedLevel = chosenLevel,
            onSelect = { level ->
                haptics.selection()
                hapticModelSelection = AidenChatModelSelection(choice.provider.id, choice.model.id, level)
                onSelectModel(choice.provider, choice.model, level)
                levelChoice = null
            },
            onDismiss = { levelChoice = null }
        )
    }
}

private data class AidenAgentSliderLevelChoice(val provider: AidenProvider, val model: AidenModel)

/**
 * Grow-only height tracker for the Agent Slider sheet: resets on width or font-scale
 * changes (rotation, split-screen, dynamic text) and otherwise keeps the tallest height
 * measured so stepping to a stop with a shorter subtitle never bounces the sheet under
 * the finger.
 */
internal fun aidenAgentSliderMinContentHeight(
    currentMinPx: Int,
    measuredWidthPx: Int,
    measuredHeightPx: Int,
    fontScale: Float,
    previousLayout: Pair<Int, Float>?
): Pair<Int, Pair<Int, Float>> {
    val layout = measuredWidthPx to fontScale
    val nextMin = if (previousLayout != layout) measuredHeightPx else maxOf(currentMinPx, measuredHeightPx)
    return nextMin to layout
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AidenAgentSliderSheetContent(
    state: AidenAgentSliderUiState,
    sliderState: AidenAgentSliderState,
    strings: AidenAgentSliderStrings,
    valueText: String,
    onSelectStop: (String) -> Unit,
    onStep: (Int) -> Unit,
    onResetToHome: () -> Unit,
    onOtherModels: () -> Unit,
    onDone: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val density = LocalDensity.current
    var minContentHeightPx by remember { mutableIntStateOf(0) }
    var measuredLayout by remember { mutableStateOf<Pair<Int, Float>?>(null) }
    val minContentHeightDp = with(density) { minContentHeightPx.toDp() }
    val title = sliderState.currentStop?.label ?: strings.customLabel
    val subtitle = sliderState.currentStop?.detail ?: listOfNotNull(
        state.customModelLabel(strings),
        AidenAgentSliderResolver.effortLabel(state.selection?.thinkingLevel, strings)
    ).joinToString(strings.detailSeparator)
    Box(
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = minContentHeightDp)
            .testTag(AidenAgentSliderTestTags.Sheet)
            .verticalScroll(rememberScrollState())
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .onSizeChanged { size ->
                    if (size.width > 0 && size.height > 0) {
                        val (nextMin, nextLayout) = aidenAgentSliderMinContentHeight(
                            currentMinPx = minContentHeightPx,
                            measuredWidthPx = size.width,
                            measuredHeightPx = size.height,
                            fontScale = density.fontScale,
                            previousLayout = measuredLayout
                        )
                        minContentHeightPx = nextMin
                        measuredLayout = nextLayout
                    }
                }
                .padding(horizontal = 20.dp)
                .padding(bottom = 20.dp)
        ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth()
        ) {
            Text(
                text = stringResource(R.string.agent_slider_title),
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                modifier = Modifier.weight(1f)
            )
            IconButton(
                onClick = onDone,
                modifier = Modifier
                    .size(48.dp)
                    .testTag(AidenAgentSliderTestTags.Done)
            ) {
                Icon(
                    imageVector = Icons.Default.Check,
                    contentDescription = stringResource(R.string.agent_slider_done),
                    tint = palette.foreground
                )
            }
        }
        Spacer(Modifier.height(4.dp))
        AnimatedContent(
            targetState = title to subtitle,
            transitionSpec = {
                if (reduceMotion) {
                    fadeIn(AidenMotion.nonSpatial(true)) togetherWith fadeOut(AidenMotion.nonSpatial(true))
                } else {
                    (fadeIn(AidenMotion.nonSpatial(false)) + slideInVertically(AidenMotion.short(false)) { it / 4 }) togetherWith
                        (fadeOut(AidenMotion.nonSpatial(false)) + slideOutVertically(AidenMotion.short(false)) { -it / 4 })
                }
            },
            label = "agent_slider_stop_header"
        ) { (shownTitle, shownSubtitle) ->
            Column(
                verticalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier.semantics(mergeDescendants = true) {
                    heading()
                }
            ) {
                Text(
                    text = shownTitle,
                    style = MaterialTheme.typography.headlineSmall,
                    fontWeight = FontWeight.Bold,
                    color = palette.foreground
                )
                Text(
                    text = shownSubtitle,
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary
                )
            }
        }
        Spacer(Modifier.height(14.dp))
        AidenAgentSliderTrack(
            state = sliderState,
            valueText = valueText,
            onSelect = onSelectStop,
            onStep = onStep
        )
        Spacer(Modifier.height(14.dp))
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            AidenAgentSliderAction(
                title = stringResource(R.string.agent_slider_other_models),
                icon = Icons.AutoMirrored.Filled.FormatListBulleted,
                enabled = true,
                onClick = onOtherModels,
                modifier = Modifier.testTag(AidenAgentSliderTestTags.OtherModels)
            )
            AidenAgentSliderAction(
                title = stringResource(R.string.agent_slider_reset_to_home),
                icon = Icons.Default.Refresh,
                enabled = sliderState.canResetToHome,
                onClick = onResetToHome,
                modifier = Modifier.testTag(AidenAgentSliderTestTags.ResetToHome)
            )
        }
        AnimatedVisibility(
            visible = state.chatSaveError != null,
            enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)) + expandVertically(AidenMotion.short(reduceMotion)),
            exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)) + shrinkVertically(AidenMotion.short(reduceMotion))
        ) {
            Column {
                Spacer(Modifier.height(8.dp))
                Text(
                    text = stringResource(R.string.agent_slider_save_failed),
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.dangerText
                )
            }
        }
        Spacer(Modifier.height(18.dp))
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .clip(MaterialTheme.shapes.medium)
                .background(palette.raised)
        ) {
            sliderState.views.forEachIndexed { index, view ->
                if (index > 0) {
                    HorizontalDivider(
                        modifier = Modifier.padding(start = 64.dp),
                        color = MaterialTheme.colorScheme.outlineVariant
                    )
                }
                AidenAgentSliderStopRow(
                    view = view,
                    index = index,
                    count = sliderState.views.size,
                    isCurrent = sliderState.position.stopIndex == index,
                    isHome = sliderState.homeIndex == index,
                    onClick = { onSelectStop(view.id) },
                    modifier = Modifier.testTag(AidenAgentSliderTestTags.stop(view.id))
                )
            }
        }
        Spacer(Modifier.height(8.dp))
        }
    }
}

@Composable
private fun AidenAgentSliderAction(
    title: String,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val ink = if (enabled) palette.foreground else palette.secondary
    Box(
        modifier = modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .clip(MaterialTheme.shapes.medium)
            .background(palette.raised)
            .clickable(
                interactionSource = interaction,
                indication = null,
                enabled = enabled,
                role = Role.Button,
                onClick = onClick
            )
            .tactilePress(interaction)
            .semantics {
                contentDescription = title
                role = Role.Button
                if (!enabled) disabled()
            }
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .heightIn(min = AidenUi.MinimumTouchTarget)
                .padding(horizontal = 14.dp)
                .clearAndSetSemantics {}
        ) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = ink,
                modifier = Modifier.size(16.dp)
            )
            Text(
                text = title,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = ink
            )
        }
    }
}

/**
 * The track: a glyph per stop, filled where a turn can run and faint where it can't, and the
 * thumb, dashed in Custom. Tap lands on the nearest runnable stop; a sideways drag previews
 * stops and lands once; an upright drag is left to the sheet's scroll. Arrow keys, TalkBack
 * custom actions and focus ring are included.
 */
@Composable
fun AidenAgentSliderTrack(
    state: AidenAgentSliderState,
    valueText: String,
    onSelect: (String) -> Unit,
    onStep: (Int) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    var previewIndex by remember(state.slider.stops) { mutableStateOf<Int?>(null) }
    var isFocused by remember { mutableStateOf(false) }
    val activeThumb = previewIndex ?: state.position.thumbIndex
    val animatedThumb by animateFloatAsState(
        targetValue = activeThumb.toFloat(),
        animationSpec = AidenMotion.snappy(reduceMotion),
        label = "agent_slider_thumb"
    )
    val showsCustom = previewIndex == null && state.position.isCustom
    val available = remember(state.views) { state.views.map { it.isAvailable } }
    val trackLabel = stringResource(R.string.agent_slider_track)
    val previousLabel = stringResource(R.string.agent_slider_previous_stop)
    val nextLabel = stringResource(R.string.agent_slider_next_stop)

    Box(
        modifier = modifier
            .fillMaxWidth()
            .height(52.dp)
            .then(
                if (isFocused) Modifier.border(2.dp, palette.focusRing, MaterialTheme.shapes.medium)
                else Modifier
            )
            .clip(MaterialTheme.shapes.medium)
            .testTag(AidenAgentSliderTestTags.Track)
            .onFocusChanged { isFocused = it.isFocused }
            .focusable()
            .onKeyEvent { event ->
                if (event.type != KeyEventType.KeyDown) return@onKeyEvent false
                when (event.key) {
                    Key.DirectionLeft -> {
                        onStep(-1)
                        true
                    }
                    Key.DirectionRight -> {
                        onStep(1)
                        true
                    }
                    else -> false
                }
            }
            .semantics {
                contentDescription = trackLabel
                stateDescription = valueText
                customActions = listOf(
                    CustomAccessibilityAction(previousLabel) {
                        onStep(-1)
                        true
                    },
                    CustomAccessibilityAction(nextLabel) {
                        onStep(1)
                        true
                    }
                )
            }
            .pointerInput(state.slider.stops, state.position, available, onSelect) {
                val inset = 14.dp.toPx()
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    val downId = down.id
                    var totalX = 0f
                    var totalY = 0f
                    var dragging = false
                    var ignored = false
                    var draggedTo: Int? = null
                    try {
                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull { it.id == downId } ?: break
                            if (!change.pressed) {
                                if (!ignored) {
                                    if (dragging) {
                                        val target = draggedTo
                                        if (target != null && target in state.views.indices) {
                                            onSelect(state.views[target].id)
                                        }
                                    } else {
                                        val nearest = AidenAgentSliderDrag.nearestAvailableStop(
                                            available,
                                            change.position.x,
                                            size.width.toFloat(),
                                            inset
                                        )
                                        if (nearest != null) onSelect(state.views[nearest].id)
                                    }
                                }
                                break
                            }
                            val dx = change.position.x - change.previousPosition.x
                            val dy = change.position.y - change.previousPosition.y
                            if (!dragging && !ignored) {
                                totalX += dx
                                totalY += dy
                                if (abs(totalX) > viewConfiguration.touchSlop || abs(totalY) > viewConfiguration.touchSlop) {
                                    if (abs(totalY) >= abs(totalX)) {
                                        ignored = true
                                        break
                                    }
                                    dragging = true
                                }
                            }
                            if (dragging) {
                                change.consume()
                                val nearest = AidenAgentSliderDrag.nearestAvailableStop(
                                    available,
                                    change.position.x,
                                    size.width.toFloat(),
                                    inset
                                )
                                if (nearest != null && nearest != draggedTo) {
                                    draggedTo = nearest
                                    previewIndex = nearest
                                }
                            }
                        }
                    } finally {
                        previewIndex = null
                    }
                }
            }
    ) {
        Canvas(modifier = Modifier.fillMaxWidth().height(52.dp)) {
            val inset = 14.dp.toPx()
            val span = (size.width - inset * 2f).coerceAtLeast(0f)
            val gaps = maxOf(state.views.size - 1, 1)
            fun x(index: Int): Float = inset + span * index.toFloat() / gaps.toFloat()
            val midY = size.height / 2f
            drawLine(
                color = palette.foreground.copy(alpha = 0.14f),
                start = Offset(inset, midY),
                end = Offset(size.width - inset, midY),
                strokeWidth = 4.dp.toPx(),
                cap = StrokeCap.Round
            )
            val thumbX = inset + span * animatedThumb / gaps.toFloat()
            if (!showsCustom && thumbX > inset) {
                drawLine(
                    color = palette.accentFill.fill,
                    start = Offset(inset, midY),
                    end = Offset(thumbX, midY),
                    strokeWidth = 4.dp.toPx(),
                    cap = StrokeCap.Round
                )
            }
            state.views.forEachIndexed { index, view ->
                val radius = if (view.isAvailable) 3.5.dp.toPx() else 2.5.dp.toPx()
                drawCircle(
                    color = palette.foreground.copy(alpha = if (view.isAvailable) 0.6f else 0.18f),
                    radius = radius,
                    center = Offset(x(index), midY)
                )
            }
            val thumbRadius = 13.dp.toPx()
            if (showsCustom) {
                drawCircle(
                    color = palette.canvas,
                    radius = thumbRadius,
                    center = Offset(thumbX, midY)
                )
                drawCircle(
                    color = palette.secondary,
                    radius = thumbRadius,
                    center = Offset(thumbX, midY),
                    style = Stroke(
                        width = 1.5.dp.toPx(),
                        pathEffect = PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 3.dp.toPx()))
                    )
                )
            } else {
                drawCircle(
                    color = Color.Black.copy(alpha = 0.18f),
                    radius = thumbRadius,
                    center = Offset(thumbX, midY + 1.dp.toPx())
                )
                drawCircle(
                    color = palette.raised,
                    radius = thumbRadius,
                    center = Offset(thumbX, midY)
                )
            }
        }
    }
}

/** One stop row shared by the sheet and Settings. */
@Composable
fun AidenAgentSliderStopRow(
    view: AidenAgentSliderStopView,
    index: Int,
    count: Int,
    isCurrent: Boolean,
    isHome: Boolean,
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val titleColor = if (view.isAvailable) palette.foreground else palette.secondary
    val accessibilityLabel = if (isHome) {
        stringResource(R.string.agent_slider_stop_home_format, view.label)
    } else {
        view.label
    }
    val clickableModifier = if (onClick != null) {
        Modifier.clickable(
            enabled = view.isAvailable,
            role = Role.Button,
            onClick = onClick
        )
    } else {
        Modifier
    }
    Box(
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .then(clickableModifier)
            .semantics(mergeDescendants = true) {
                contentDescription = accessibilityLabel
                stateDescription = view.detail
                if (isCurrent) selected = true
                if (onClick != null && !view.isAvailable) disabled()
            }
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 52.dp)
                .padding(horizontal = 12.dp)
                .clearAndSetSemantics {}
        ) {
            AidenAgentSliderPlaceGlyph(index = index, count = count)
            Column(
                verticalArrangement = Arrangement.spacedBy(2.dp),
                modifier = Modifier.weight(1f)
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    Text(
                        text = view.label,
                        style = MaterialTheme.typography.bodyLarge,
                        fontWeight = if (isCurrent) FontWeight.SemiBold else FontWeight.Normal,
                        color = titleColor,
                        maxLines = 1
                    )
                    if (isHome) {
                        Icon(
                            imageVector = Icons.Outlined.Home,
                            contentDescription = null,
                            tint = palette.secondary,
                            modifier = Modifier.size(14.dp)
                        )
                    }
                }
                Text(
                    text = view.detail,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary
                )
            }
            Spacer(Modifier.width(8.dp))
            AnimatedVisibility(
                visible = isCurrent,
                enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)) + scaleIn(AidenMotion.snappy(reduceMotion), initialScale = 0.7f),
                exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)) + scaleOut(AidenMotion.snappy(reduceMotion), targetScale = 0.7f)
            ) {
                Icon(
                    imageVector = Icons.Default.Check,
                    contentDescription = null,
                    tint = palette.accentText,
                    modifier = Modifier.size(20.dp)
                )
            }
        }
    }
}

/** Where a stop sits on the slider, as dots: its own dot larger. */
@Composable
fun AidenAgentSliderPlaceGlyph(
    index: Int,
    count: Int,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(2.dp, Alignment.CenterHorizontally),
        modifier = modifier
            .width(40.dp)
            .clearAndSetSemantics {}
    ) {
        repeat(count) { dot ->
            val size = if (dot == index) 6.dp else 3.dp
            Box(
                modifier = Modifier
                    .size(size)
                    .clip(CircleShape)
                    .background(palette.foreground.copy(alpha = if (dot == index) 0.85f else 0.35f))
            )
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AidenAgentSliderLevelSheet(
    model: AidenModel,
    levels: List<String>,
    selectedLevel: String?,
    onSelect: (String) -> Unit,
    onDismiss: () -> Unit
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val body: @Composable () -> Unit = {
        Column(
            verticalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp)
                .padding(bottom = 20.dp)
        ) {
            Text(
                text = stringResource(R.string.agent_slider_thinking_title),
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                modifier = Modifier.semantics { heading() }
            )
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(MaterialTheme.shapes.medium)
                    .background(palette.raised)
                    .selectableGroup()
            ) {
                levels.forEach { level ->
                    val selected = level == selectedLevel
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 52.dp)
                            .selectable(
                                selected = selected,
                                role = Role.RadioButton,
                                onClick = { onSelect(level) }
                            )
                            .testTag("aiden.modelPicker.level.$level")
                            .padding(horizontal = 16.dp)
                    ) {
                        Text(
                            text = model.thinkingLabel(level),
                            style = MaterialTheme.typography.bodyLarge,
                            color = palette.foreground,
                            modifier = Modifier.weight(1f)
                        )
                        RadioButton(
                            selected = selected,
                            onClick = null,
                            colors = RadioButtonDefaults.colors(
                                selectedColor = palette.accent,
                                unselectedColor = palette.secondary
                            )
                        )
                    }
                }
            }
        }
    }
    if (reduceMotion) {
        AidenStillBottomSheet(
            onDismiss = onDismiss,
            containerColor = palette.canvas,
            showsDragHandle = true
        ) { body() }
    } else {
        ModalBottomSheet(
            onDismissRequest = onDismiss,
            sheetState = sheetState,
            containerColor = palette.canvas,
            dragHandle = { BottomSheetDefaults.DragHandle() }
        ) { body() }
    }
}
