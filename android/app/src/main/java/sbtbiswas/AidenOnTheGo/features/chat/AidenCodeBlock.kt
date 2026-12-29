package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.DisableSelection
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Code
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Fullscreen
import androidx.compose.material.icons.filled.Visibility
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress

/** How long the copy pill reads "Copied" before it reverts. */
internal const val AIDEN_CODE_COPY_CONFIRMATION_MS = 2_000L

/**
 * Syntax-styled code container with header bar, language label, and a copy pill that
 * morphs to a "Copied" confirmation and reverts. A finished `svg` block also gets an
 * inline sandboxed preview with a Preview/Code toggle and a fullscreen drawing view.
 */
@Composable
fun AidenCodeBlock(
    code: String,
    language: String?,
    palette: AidenPalette,
    onCopy: (String) -> Unit,
    modifier: Modifier = Modifier,
    isOpen: Boolean = false
) {
    var copyCount by remember { mutableIntStateOf(0) }
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copyCount) {
        if (copyCount > 0) {
            copied = true
            delay(AIDEN_CODE_COPY_CONFIRMATION_MS)
            copied = false
        }
    }
    val haptics = LocalAidenHaptics.current
    val svgPreviewOffered = remember(code, language, isOpen) {
        AidenSvgPreview.offersView(language, code, isOpen)
    }
    var showPreview by rememberSaveable { mutableStateOf(true) }
    var showFullscreen by rememberSaveable { mutableStateOf(false) }

    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerLow,
        shape = MaterialTheme.shapes.medium,
        modifier = modifier.fillMaxWidth()
    ) {
        Column {
            // Header Bar: language badge and actions never join a text selection.
            DisableSelection {
                Surface(
                    color = palette.raised,
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 12.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = language?.uppercase()?.ifEmpty { stringResource(R.string.chat_code_label) }
                                ?: stringResource(R.string.chat_code_label),
                            style = MaterialTheme.typography.labelSmall,
                            fontWeight = FontWeight.Bold,
                            fontFamily = FontFamily.Monospace,
                            color = palette.secondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f)
                        )
                        if (svgPreviewOffered) {
                            IconButton(
                                onClick = { showPreview = !showPreview },
                                modifier = Modifier.size(48.dp)
                            ) {
                                Icon(
                                    imageVector = if (showPreview) Icons.Default.Code else Icons.Default.Visibility,
                                    contentDescription = stringResource(
                                        if (showPreview) R.string.markdown_svg_show_code
                                        else R.string.markdown_svg_show_preview
                                    ),
                                    tint = palette.secondary,
                                    modifier = Modifier.size(18.dp)
                                )
                            }
                            IconButton(
                                onClick = { showFullscreen = true },
                                modifier = Modifier.size(48.dp)
                            ) {
                                Icon(
                                    imageVector = Icons.Default.Fullscreen,
                                    contentDescription = stringResource(R.string.markdown_svg_fullscreen),
                                    tint = palette.secondary,
                                    modifier = Modifier.size(18.dp)
                                )
                            }
                        }
                        AidenCodeCopyPill(
                            copied = copied,
                            palette = palette,
                            onClick = {
                                haptics.selection()
                                onCopy(code)
                                copyCount++
                            }
                        )
                    }
                }
            }

            if (svgPreviewOffered && showPreview) {
                AidenSvgPreviewWebView(
                    source = code,
                    palette = palette,
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(240.dp),
                    scrollable = false,
                    zoomable = false
                )
            } else {
                // Code Content
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState())
                        .padding(14.dp)
                ) {
                    Text(
                        text = code,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 13.sp,
                        lineHeight = 18.sp,
                        color = palette.foreground
                    )
                }
            }
        }
    }
    if (showFullscreen) {
        AidenSvgFullscreenDialog(
            source = code,
            palette = palette,
            onDismiss = { showFullscreen = false }
        )
    }
}

@Composable
private fun AidenCodeCopyPill(
    copied: Boolean,
    palette: AidenPalette,
    onClick: () -> Unit
) {
    val reduceMotion = aidenReduceMotion()
    val copyDescription = stringResource(if (copied) R.string.chat_code_copied else R.string.chat_code_copy_cd)
    val interaction = remember { MutableInteractionSource() }
    val fill by animateColorAsState(
        targetValue = if (copied) palette.success.copy(alpha = 0.14f) else MaterialTheme.colorScheme.surfaceContainerHigh,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "copy_pill_fill"
    )
    Box(
        modifier = Modifier
            .minimumInteractiveComponentSize()
            .tactilePress(interaction)
            .clickable(
                interactionSource = interaction,
                indication = LocalIndication.current,
                role = Role.Button,
                onClick = onClick
            )
            .semantics {
                contentDescription = copyDescription
                liveRegion = LiveRegionMode.Polite
                role = Role.Button
            },
        contentAlignment = Alignment.Center
    ) {
        Surface(
            shape = CircleShape,
            color = fill,
            modifier = Modifier.clearAndSetSemantics { }
        ) {
            AnimatedContent(
                targetState = copied,
                transitionSpec = {
                    fadeIn(AidenMotion.nonSpatial(reduceMotion)) togetherWith
                        fadeOut(AidenMotion.nonSpatial(reduceMotion))
                },
                label = "copy_pill_content",
                modifier = Modifier.animateContentSize(AidenMotion.spatial(reduceMotion))
            ) { isCopied ->
                Row(
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp)
                ) {
                    val ink = if (isCopied) palette.successText else palette.secondary
                    Icon(
                        imageVector = if (isCopied) Icons.Default.Check else Icons.Default.ContentCopy,
                        contentDescription = null,
                        tint = ink,
                        modifier = Modifier.size(14.dp)
                    )
                    Text(
                        text = if (isCopied) stringResource(R.string.chat_code_copied)
                        else stringResource(R.string.chat_code_copy),
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = ink
                    )
                }
            }
        }
    }
}
