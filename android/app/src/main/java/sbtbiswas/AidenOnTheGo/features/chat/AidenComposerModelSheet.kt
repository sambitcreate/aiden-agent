package sbtbiswas.AidenOnTheGo.features.chat

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.RadioButton
import androidx.compose.material3.RadioButtonDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.shared.AidenModelPicker
import sbtbiswas.AidenOnTheGo.features.shared.AidenModelRoute
import sbtbiswas.AidenOnTheGo.features.shared.AidenProviderIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenStillBottomSheet
import sbtbiswas.AidenOnTheGo.features.shared.toModelPickerProvider
import sbtbiswas.AidenOnTheGo.models.AidenModel
import sbtbiswas.AidenOnTheGo.models.AidenProvider
import sbtbiswas.AidenOnTheGo.ui.theme.AidenConnectedColumn
import sbtbiswas.AidenOnTheGo.ui.theme.AidenGroupCard
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSectionLabel
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSegmentedPillRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.rememberAidenFullSheetState

/** Whether selecting [model] should drill into an inline thinking-level picker step. */
internal fun aidenShouldDrillIntoThinkingLevels(model: AidenModel): Boolean =
    model.thinkingLevels.orEmpty().size > 1

/**
 * Model & Thinking sheet opened from the composer's model pill, built on the shared
 * model picker. Thinking effort sits under the current-model summary as a connected
 * segmented selector (or a connected radio list for long ladders) and applies in place;
 * picking a model with multiple thinking levels drills into an inline effort step so
 * model and thinking level are chosen together, while a model without multiple levels
 * applies immediately and closes the sheet.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun AidenComposerModelSheet(
    availableProviders: List<AidenProvider>,
    selectedProvider: AidenProvider?,
    selectedModel: AidenModel?,
    selectedThinkingLevel: String?,
    onSelectModel: (AidenProvider, AidenModel, String?) -> Unit,
    onDismiss: () -> Unit,
    defaultRoute: AidenModelRoute? = null,
    recentRoutes: List<AidenModelRoute> = emptyList()
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val sheetState = rememberAidenFullSheetState()
    val scope = rememberCoroutineScope()
    val thinkingLevels = selectedModel?.thinkingLevels.orEmpty()
    val thinkingSelector = if (selectedProvider != null && selectedModel != null) {
        aidenComposerThinkingSelector(thinkingLevels)
    } else {
        AidenComposerThinkingSelector.NONE
    }
    val pickerProviders = remember(availableProviders) { availableProviders.map { it.toModelPickerProvider() } }
    val selection = if (selectedProvider != null && selectedModel != null) {
        AidenModelRoute(selectedProvider.id, selectedModel.id)
    } else null
    var drillChoice by remember { mutableStateOf<Pair<AidenProvider, AidenModel>?>(null) }

    fun close() {
        if (reduceMotion) {
            onDismiss()
        } else {
            scope.launch { sheetState.hide() }.invokeOnCompletion {
                if (!sheetState.isVisible) onDismiss()
            }
        }
    }

    val sheetTitle = stringResource(
        if (thinkingSelector == AidenComposerThinkingSelector.NONE) R.string.model_picker_title
        else R.string.model_picker_title_with_thinking
    )

    val body: @Composable () -> Unit = {
        BackHandler(enabled = drillChoice != null) {
            drillChoice = null
        }
        AnimatedContent(
            targetState = drillChoice,
            transitionSpec = {
                if (reduceMotion) {
                    EnterTransition.None togetherWith ExitTransition.None
                } else if (targetState != null) {
                    (slideInHorizontally(AidenMotion.spatial(false)) { it / 3 } + fadeIn(AidenMotion.nonSpatial(false)))
                        .togetherWith(slideOutHorizontally(AidenMotion.spatial(false)) { -it / 4 } + fadeOut(AidenMotion.nonSpatial(false)))
                } else {
                    (slideInHorizontally(AidenMotion.spatial(false)) { -it / 3 } + fadeIn(AidenMotion.nonSpatial(false)))
                        .togetherWith(slideOutHorizontally(AidenMotion.spatial(false)) { it / 4 } + fadeOut(AidenMotion.nonSpatial(false)))
                }
            },
            label = "composer_model_sheet_step"
        ) { choice ->
            if (choice == null) {
                Column(modifier = Modifier.fillMaxWidth().fillMaxHeight()) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = AidenUi.ScreenGutter, end = 8.dp, top = 8.dp, bottom = 8.dp)
                    ) {
                        Text(
                            text = sheetTitle,
                            style = MaterialTheme.typography.titleLarge,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.foreground,
                            modifier = Modifier
                                .weight(1f)
                                .semantics { heading() }
                        )
                        IconButton(onClick = ::close) {
                            Icon(Icons.Default.Close, contentDescription = stringResource(R.string.model_picker_close))
                        }
                    }
                    AidenModelPicker(
                        providers = pickerProviders,
                        selection = selection,
                        onSelect = { entry ->
                            val provider = availableProviders.firstOrNull { it.id == entry.provider.id }
                            val model = provider?.models?.firstOrNull { it.id == entry.model.id }
                            if (provider != null && model != null) {
                                if (aidenShouldDrillIntoThinkingLevels(model)) {
                                    drillChoice = provider to model
                                } else {
                                    onSelectModel(provider, model, model.thinkingLevels?.singleOrNull())
                                    close()
                                }
                            } else {
                                close()
                            }
                        },
                        defaultRoute = defaultRoute,
                        allowsDefault = true,
                        recentRoutes = recentRoutes,
                        containerColor = palette.raised,
                        onConfirmCurrent = ::close,
                        header = {
                            if (thinkingSelector != AidenComposerThinkingSelector.NONE &&
                                selectedProvider != null &&
                                selectedModel != null
                            ) {
                                Spacer(Modifier.height(8.dp))
                                AidenSectionLabel(stringResource(R.string.model_picker_thinking))
                                val current = aidenComposerSelectedThinkingLevel(selectedModel, selectedThinkingLevel)
                                val pickLevel: (String) -> Unit = { level ->
                                    onSelectModel(selectedProvider, selectedModel, level)
                                }
                                if (thinkingSelector == AidenComposerThinkingSelector.SEGMENTED && current != null) {
                                    AidenSegmentedPillRow(
                                        options = thinkingLevels,
                                        selected = current,
                                        onSelect = pickLevel,
                                        label = { selectedModel.thinkingLabel(it) }
                                    )
                                } else {
                                    AidenConnectedColumn(modifier = Modifier.selectableGroup()) {
                                        thinkingLevels.forEachIndexed { index, level ->
                                            AidenComposerRadioCard(
                                                index = index,
                                                count = thinkingLevels.size,
                                                selected = level == current,
                                                onClick = { if (level != current) pickLevel(level) }
                                            ) {
                                                Text(
                                                    text = selectedModel.thinkingLabel(level),
                                                    style = MaterialTheme.typography.bodyLarge,
                                                    color = palette.foreground,
                                                    modifier = Modifier.weight(1f)
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        },
                        modifier = Modifier.weight(1f)
                    )
                }
            } else {
                val (provider, model) = choice
                val levels = model.thinkingLevels.orEmpty()
                val preselectedLevel = if (provider.id == selectedProvider?.id && model.id == selectedModel?.id) {
                    aidenComposerSelectedThinkingLevel(model, selectedThinkingLevel)
                } else {
                    model.effectiveThinkingLevel
                }
                Column(modifier = Modifier.fillMaxWidth().fillMaxHeight()) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 8.dp, end = 8.dp, top = 8.dp, bottom = 8.dp)
                    ) {
                        IconButton(onClick = { drillChoice = null }) {
                            Icon(
                                Icons.AutoMirrored.Filled.ArrowBack,
                                contentDescription = stringResource(R.string.action_back),
                                tint = palette.foreground
                            )
                        }
                        Text(
                            text = model.label,
                            style = MaterialTheme.typography.titleLarge,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.foreground,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier
                                .weight(1f)
                                .padding(horizontal = 4.dp)
                                .semantics { heading() }
                        )
                        IconButton(onClick = ::close) {
                            Icon(Icons.Default.Close, contentDescription = stringResource(R.string.model_picker_close))
                        }
                    }
                    Column(
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .weight(1f)
                            .verticalScroll(rememberScrollState())
                            .padding(horizontal = AidenUi.ScreenGutter, vertical = 8.dp)
                    ) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            AidenProviderIcon(
                                providerId = provider.id,
                                providerLabel = provider.label,
                                modelId = model.id,
                                artwork = provider.artwork,
                                size = 18.dp,
                                modifier = Modifier.clearAndSetSemantics {}
                            )
                            Spacer(Modifier.width(8.dp))
                            Text(
                                text = provider.label,
                                style = MaterialTheme.typography.bodyMedium,
                                color = palette.secondary
                            )
                        }
                        Spacer(Modifier.height(4.dp))
                        AidenSectionLabel(stringResource(R.string.model_picker_thinking))
                        AidenConnectedColumn(modifier = Modifier.selectableGroup()) {
                            levels.forEachIndexed { index, level ->
                                AidenComposerRadioCard(
                                    index = index,
                                    count = levels.size,
                                    selected = level == preselectedLevel,
                                    onClick = {
                                        onSelectModel(provider, model, level)
                                        close()
                                    }
                                ) {
                                    Text(
                                        text = model.thinkingLabel(level),
                                        style = MaterialTheme.typography.bodyLarge,
                                        color = palette.foreground,
                                        modifier = Modifier.weight(1f)
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (reduceMotion) {
        AidenStillBottomSheet(onDismiss = onDismiss, containerColor = palette.raised, showsDragHandle = false) { body() }
    } else {
        ModalBottomSheet(
            onDismissRequest = onDismiss,
            sheetState = sheetState,
            containerColor = palette.raised,
            dragHandle = null,
            sheetGesturesEnabled = AidenUi.ScrollableSheetGesturesEnabled
        ) {
            body()
        }
    }
}

/** Connected group card announced as a radio choice; selection is the radio plus a tonal fill. */
@Composable
private fun AidenComposerRadioCard(
    index: Int,
    count: Int,
    selected: Boolean,
    onClick: () -> Unit,
    content: @Composable RowScope.() -> Unit
) {
    val palette = AidenTheme.palette
    AidenGroupCard(
        index = index,
        count = count,
        selected = selected,
        onClick = onClick,
        role = Role.RadioButton,
        containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
        modifier = Modifier.semantics { this.selected = selected }
    ) {
        content()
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
