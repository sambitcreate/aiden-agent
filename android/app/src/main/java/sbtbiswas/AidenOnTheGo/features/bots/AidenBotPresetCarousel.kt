package sbtbiswas.AidenOnTheGo.features.bots

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Schedule
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenBotPreset
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth

/** Empty Bots home: a paged carousel of starter Bots with Start chat and Create my own. */
@Composable
fun AidenMeetYourFirstBot(
    presets: List<AidenBotPreset>,
    startingPresetId: String?,
    onStartChat: (AidenBotPreset) -> Unit,
    onCreateMyOwn: () -> Unit,
    modifier: Modifier = Modifier,
    notice: String? = null
) {
    val palette = AidenTheme.palette
    val pager = rememberPagerState { presets.size }
    Column(modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
        Text(
            stringResource(R.string.bot_presets_title),
            style = MaterialTheme.typography.headlineSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.foreground
        )
        Spacer(Modifier.height(16.dp))
        HorizontalPager(
            state = pager,
            contentPadding = PaddingValues(horizontal = 36.dp),
            pageSpacing = 12.dp,
            modifier = Modifier.fillMaxWidth()
        ) { page ->
            AidenBotPresetCard(presets[page])
        }
        Spacer(Modifier.height(12.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            presets.indices.forEach { index ->
                Box(
                    Modifier
                        .size(6.dp)
                        .clip(CircleShape)
                        .background(if (index == pager.currentPage) palette.foreground else palette.secondary.copy(alpha = 0.35f))
                )
            }
        }
        Spacer(Modifier.height(20.dp))
        val current = presets.getOrNull(pager.currentPage)
        Column(
            Modifier.fillMaxWidth().padding(horizontal = AidenUi.ScreenGutter),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            if (notice != null) {
                Text(notice, style = MaterialTheme.typography.bodySmall, color = palette.danger, textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth())
            }
            AidenPrimaryButton(
                // A template that already made a live Bot opens it instead of making another.
                text = stringResource(if (current?.existingBotId != null) R.string.bot_presets_open else R.string.bot_presets_start_chat),
                enabled = current != null && startingPresetId == null,
                onClick = { current?.let(onStartChat) },
                modifier = Modifier.fillMaxWidth()
            )
            AidenTonalButton(
                text = stringResource(R.string.bot_presets_create_my_own),
                onClick = onCreateMyOwn,
                modifier = Modifier.fillMaxWidth()
            )
        }
    }
}

@Composable
private fun AidenBotPresetCard(preset: AidenBotPreset) {
    val palette = AidenTheme.palette
    Surface(color = palette.raised, shape = MaterialTheme.shapes.extraLarge, modifier = Modifier.fillMaxWidth()) {
        Column(
            Modifier.padding(20.dp).fillMaxWidth(),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            AidenBotSemanticAvatarView(
                avatar = AidenBotSemanticAvatar.Recipe(preset.avatar),
                name = preset.name,
                size = 88.dp
            )
            Text(preset.name, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold, color = palette.foreground)
            if (preset.subtitle.isNotBlank()) {
                Text(preset.subtitle, style = MaterialTheme.typography.bodyMedium, color = palette.secondary, textAlign = TextAlign.Center)
            }
            if (preset.suggestedConnections.isNotEmpty()) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    preset.suggestedConnections.forEach { chip ->
                        AidenBotConnectionIcon(chip.iconId, chip.name, size = 32.dp)
                    }
                }
            }
            preset.sample?.takeIf { it.isNotEmpty() }?.let { lines ->
                // A made-up sample of what the Bot says, shown faded so it never reads as real.
                Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    lines.take(3).forEach { line ->
                        Text(
                            line,
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary.copy(alpha = 0.7f),
                            textAlign = TextAlign.Center,
                            maxLines = 2,
                            modifier = Modifier.fillMaxWidth()
                        )
                    }
                }
            }
            preset.suggestedRoutine?.let { routine ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(Icons.Default.Schedule, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(14.dp))
                    Spacer(Modifier.width(4.dp))
                    Text(stringResource(R.string.bot_presets_routine, routine.name, routine.label), style = MaterialTheme.typography.labelMedium, color = palette.secondary)
                }
            }
            preset.version?.let { version ->
                Text(stringResource(R.string.bot_presets_version, version), style = MaterialTheme.typography.labelSmall, color = palette.secondary)
            }
        }
    }
}

/**
 * Revision 61 (`bot:templates`) modal sheet matching iOS `AidenBotTemplatesView`:
 * lists the host's Bot templates with version, sample copy, and Use / Open actions.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenBotTemplatesSheet(
    presets: List<AidenBotPreset>,
    onDismiss: () -> Unit,
    onUse: (AidenBotPreset) -> Unit,
    onOpen: (String) -> Unit = {},
    isBusy: Boolean = false,
    canCreate: Boolean = true
) {
    val palette = AidenTheme.palette
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = palette.canvas
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .aidenReadableWidth()
                .navigationBarsPadding()
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
            ) {
                Text(
                    text = stringResource(R.string.bot_templates_title),
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    modifier = Modifier
                        .weight(1f)
                        .semantics { heading() }
                )
                IconButton(onClick = onDismiss) {
                    Icon(
                        imageVector = Icons.Default.Close,
                        contentDescription = stringResource(R.string.action_close),
                        tint = palette.foreground
                    )
                }
            }
            LazyColumn(
                contentPadding = PaddingValues(
                    start = AidenUi.ScreenGutter,
                    end = AidenUi.ScreenGutter,
                    top = 8.dp,
                    bottom = 24.dp
                ),
                verticalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                items(presets, key = { it.id }) { preset ->
                    AidenBotTemplateRowCard(
                        preset = preset,
                        isBusy = isBusy,
                        canCreate = canCreate,
                        onUse = { onUse(preset) },
                        onOpen = onOpen
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenBotTemplateRowCard(
    preset: AidenBotPreset,
    isBusy: Boolean,
    canCreate: Boolean,
    onUse: () -> Unit,
    onOpen: (String) -> Unit
) {
    val palette = AidenTheme.palette
    Surface(
        color = palette.raised,
        shape = MaterialTheme.shapes.large,
        modifier = Modifier.fillMaxWidth()
    ) {
        Row(
            verticalAlignment = Alignment.Top,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier.padding(16.dp)
        ) {
            AidenBotSemanticAvatarView(
                avatar = AidenBotSemanticAvatar.Recipe(preset.avatar),
                name = preset.name,
                size = 44.dp
            )
            Column(
                verticalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier.weight(1f)
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text(
                        text = preset.name,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false)
                    )
                    preset.version?.let { version ->
                        Text(
                            text = stringResource(R.string.bot_presets_version, version),
                            style = MaterialTheme.typography.labelSmall,
                            color = palette.secondary
                        )
                    }
                }
                if (preset.subtitle.isNotBlank()) {
                    Text(
                        text = preset.subtitle,
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.secondary
                    )
                }
                preset.sample?.firstOrNull()?.takeIf { it.isNotBlank() }?.let { sample ->
                    Text(
                        text = stringResource(R.string.bot_templates_sample_quote, sample),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                Spacer(Modifier.height(4.dp))
                val existingId = preset.existingBotId
                if (existingId != null) {
                    AidenTonalButton(
                        text = stringResource(R.string.bot_presets_open),
                        onClick = { onOpen(existingId) }
                    )
                } else {
                    AidenPrimaryButton(
                        text = stringResource(R.string.bot_templates_use),
                        enabled = !isBusy && canCreate,
                        onClick = onUse
                    )
                }
            }
        }
    }
}
