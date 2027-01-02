package sbtbiswas.AidenOnTheGo.features.settings

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.outlined.Tune
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderController
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderLoadError
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderSettingsUiState
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderStopRow
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderTestTags
import sbtbiswas.AidenOnTheGo.features.chat.aidenAgentSliderStrings
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderResolver
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderRowValue
import sbtbiswas.AidenOnTheGo.models.AidenModelCatalog
import sbtbiswas.AidenOnTheGo.models.aidenAgentSliderRowValue
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme

/**
 * Settings → Agent Slider: the paired computer's stops, read-only. The slider is edited on
 * the computer (Settings → Models & Context → Agent Slider); here each stop shows its model
 * and effort, why it can't run, and which one is home.
 */
@Composable
fun AidenAgentSliderSettingsScreen(
    controller: AidenAgentSliderController,
    onNavigateBack: () -> Unit
) {
    val state by controller.state.collectAsStateWithLifecycle()
    LaunchedEffect(controller) { controller.refreshSettings() }
    AidenAgentSliderSettingsScreen(
        state = state.settings,
        onRetry = controller::loadSettings,
        onNavigateBack = onNavigateBack
    )
}

@Composable
fun AidenAgentSliderSettingsScreen(
    state: AidenAgentSliderSettingsUiState,
    onRetry: () -> Unit,
    onNavigateBack: () -> Unit
) {
    val palette = AidenTheme.palette
    val strings = aidenAgentSliderStrings()
    val catalog = state.catalog
    val slider = catalog?.agentSlider
    val views = remember(slider, catalog, strings) {
        if (slider != null) {
            AidenAgentSliderResolver.views(slider, catalog, strings)
        } else {
            emptyList()
        }
    }
    val homeIndex = remember(slider) {
        if (slider != null) AidenAgentSliderResolver.homeStopIndex(slider) else 0
    }
    val errorText = when (state.error) {
        AidenAgentSliderLoadError.NOT_CONNECTED -> stringResource(R.string.agent_slider_settings_error_not_connected)
        AidenAgentSliderLoadError.FAILED -> stringResource(R.string.agent_slider_settings_error_failed)
        null -> null
    }

    AidenSettingsScaffold(
        title = stringResource(R.string.agent_slider_title),
        onNavigateBack = onNavigateBack
    ) {
        if (slider != null) {
            item(key = "stops") {
                AidenSettingsGroup(
                    title = null,
                    footer = stringResource(R.string.agent_slider_settings_footer)
                ) {
                    views.forEachIndexed { index, view ->
                        row(dividerInset = 64.dp) {
                            AidenAgentSliderStopRow(
                                view = view,
                                index = index,
                                count = views.size,
                                isCurrent = false,
                                isHome = index == homeIndex,
                                modifier = Modifier.testTag(AidenAgentSliderTestTags.settingsStop(view.id))
                            )
                        }
                    }
                }
            }
        } else if (catalog != null) {
            item(key = "empty") {
                AidenSettingsGroup(title = null) {
                    row(dividerInset = 16.dp) {
                        val message = stringResource(
                            if (state.unreadable) R.string.agent_slider_settings_unreadable
                            else R.string.agent_slider_settings_not_set_up
                        )
                        Text(
                            text = message,
                            style = MaterialTheme.typography.bodyMedium,
                            color = palette.secondary,
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 56.dp)
                                .padding(horizontal = 16.dp, vertical = 16.dp)
                        )
                    }
                }
            }
        } else if (state.error == null) {
            item(key = "loading") {
                val loadingLabel = stringResource(R.string.agent_slider_settings_loading)
                AidenSettingsGroup(
                    title = null,
                    modifier = Modifier
                        .testTag(AidenAgentSliderTestTags.SettingsLoading)
                        .semantics(mergeDescendants = true) { contentDescription = loadingLabel }
                ) {
                    repeat(3) {
                        row(dividerInset = 64.dp) {
                            AidenAgentSliderSkeletonRow()
                        }
                    }
                }
            }
        }

        if (errorText != null) {
            item(key = "error") {
                AidenSettingsGroup(title = null) {
                    row(dividerInset = 16.dp) {
                        Text(
                            text = errorText,
                            style = MaterialTheme.typography.bodyMedium,
                            color = palette.dangerText,
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 56.dp)
                                .padding(horizontal = 16.dp, vertical = 16.dp)
                        )
                    }
                    row(dividerInset = 16.dp) {
                        val tryAgain = stringResource(R.string.agent_slider_settings_try_again)
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 56.dp)
                                .clickable(role = Role.Button, onClick = onRetry)
                                .testTag(AidenAgentSliderTestTags.SettingsRetry)
                                .padding(horizontal = 16.dp)
                        ) {
                            Icon(
                                imageVector = Icons.Default.Refresh,
                                contentDescription = null,
                                tint = palette.foreground
                            )
                            Text(
                                text = tryAgain,
                                style = MaterialTheme.typography.bodyLarge,
                                color = palette.foreground
                            )
                        }
                    }
                }
            }
        }
    }
}

/** A stop row's shape while the stops load: the place glyph, name and detail, as soft bars. */
@Composable
private fun AidenAgentSliderSkeletonRow() {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .padding(horizontal = 12.dp)
    ) {
        AidenSkeletonBlock(
            width = 40.dp,
            height = 8.dp,
            shape = CircleShape
        )
        Column(
            verticalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier.weight(1f)
        ) {
            AidenSkeletonBlock(width = 96.dp, height = 12.dp)
            AidenSkeletonBlock(width = 168.dp, height = 10.dp)
        }
    }
}

/**
 * The Settings root row for Agent Slider later workers place beside Providers. It shows the
 * home stop's name, or Not set up / Update Aiden / Unavailable, with a skeleton while loading.
 */
@Composable
fun AidenAgentSliderRootRow(
    catalog: AidenModelCatalog?,
    unreadable: Boolean,
    failed: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val summary = aidenAgentSliderRowValue(catalog, unreadable, failed)
    val value = when (summary) {
        AidenAgentSliderRowValue.Loading -> null
        is AidenAgentSliderRowValue.Home -> summary.name
        AidenAgentSliderRowValue.NotSetUp -> stringResource(R.string.agent_slider_settings_not_setup_value)
        AidenAgentSliderRowValue.Unreadable -> stringResource(R.string.agent_slider_settings_update_value)
        AidenAgentSliderRowValue.Unavailable -> stringResource(R.string.agent_slider_settings_unavailable_value)
    }
    val loadingLabel = stringResource(R.string.agent_slider_settings_loading)
    AidenSettingsListItem(
        headline = stringResource(R.string.agent_slider_title),
        modifier = modifier
            .clickable(role = Role.Button, onClick = onClick)
            .testTag(AidenAgentSliderTestTags.SettingsRow)
            .semantics { if (summary == AidenAgentSliderRowValue.Loading) stateDescription = loadingLabel },
        supporting = null,
        leading = {
            Icon(
                imageVector = Icons.Outlined.Tune,
                contentDescription = null,
                tint = palette.secondary
            )
        },
        trailing = {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                if (summary == AidenAgentSliderRowValue.Loading) {
                    AidenSkeletonBlock(width = 52.dp, height = 12.dp)
                } else if (value != null) {
                    Text(
                        text = value,
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.Medium,
                        color = palette.secondary
                    )
                }
                Icon(
                    imageVector = Icons.AutoMirrored.Filled.KeyboardArrowRight,
                    contentDescription = null,
                    tint = palette.secondary
                )
            }
        }
    )
}
