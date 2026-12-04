package sbtbiswas.AidenOnTheGo.ui.theme

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.SheetState
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.IconButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextFieldColors
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.painter.Painter
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp

/** Shared visual metrics for the Android client. */
object AidenUi {
    val ScreenGutter = 20.dp
    val SectionGap = 28.dp
    val RowVerticalPadding = 14.dp
    val MinimumTouchTarget = 48.dp
    val ComposerRadius = 30.dp

    // Long-form sheets contain their own scrollable surface. Let that surface own
    // vertical gestures so it cannot fight the sheet at the expanded boundary.
    const val ScrollableSheetGesturesEnabled = false
}

/**
 * Sheet state for long-form sheets. They open fully expanded: their own scrolling
 * surface owns vertical gestures, so a half-height detent could never be expanded.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun rememberAidenFullSheetState(): SheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)

/**
 * Shared button content padding, matching the desktop Untitled button scale
 * (medium: 16dp horizontal). Heights stay on Material's 40dp minimum.
 * Filled, tonal, and outlined buttons keep Material's roomier 24dp default.
 */
object AidenButtonDefaults {
    val TextContentPadding = PaddingValues(horizontal = 16.dp, vertical = 8.dp)
}

/**
 * Filled (tonal) text-field colors used across forms and dialogs.
 *
 * Fields rest on a low tonal container and step up one container tone when focused.
 * No indicator line or accent label/border change on focus; the caret keeps the accent.
 */
@Composable
fun aidenTextFieldColors(): TextFieldColors = TextFieldDefaults.colors(
    focusedContainerColor = MaterialTheme.colorScheme.surfaceContainer,
    unfocusedContainerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    focusedLabelColor = MaterialTheme.colorScheme.onSurfaceVariant,
    unfocusedLabelColor = MaterialTheme.colorScheme.onSurfaceVariant,
    disabledContainerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    errorContainerColor = MaterialTheme.colorScheme.errorContainer,
    focusedIndicatorColor = androidx.compose.ui.graphics.Color.Transparent,
    unfocusedIndicatorColor = androidx.compose.ui.graphics.Color.Transparent,
    disabledIndicatorColor = androidx.compose.ui.graphics.Color.Transparent,
    errorIndicatorColor = androidx.compose.ui.graphics.Color.Transparent
)

/** Quiet circular toolbar action with a full accessibility-sized hit target. */
@Composable
fun AidenToolbarAction(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    IconButton(
        onClick = onClick,
        modifier = modifier.size(AidenUi.MinimumTouchTarget)
    ) {
        Icon(
            imageVector = icon,
            contentDescription = contentDescription,
            tint = palette.foreground,
            modifier = Modifier.size(21.dp)
        )
    }
}

@Composable
fun AidenSectionLabel(
    text: String,
    modifier: Modifier = Modifier
) {
    Text(
        text = text,
        style = MaterialTheme.typography.titleSmall,
        fontWeight = FontWeight.SemiBold,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = modifier
    )
}

/** Consistent quiet empty state for list and detail surfaces. */
@Composable
fun AidenEmptyState(
    icon: ImageVector,
    title: String,
    body: String,
    modifier: Modifier = Modifier,
    action: (@Composable () -> Unit)? = null
) {
    val palette = AidenTheme.palette
    AidenEmptyStateLayout(
        iconContent = {
            Icon(icon, contentDescription = null, tint = palette.accent, modifier = Modifier.size(24.dp))
        },
        title = title,
        body = body,
        modifier = modifier,
        action = action
    )
}

@Composable
fun AidenEmptyState(
    painter: Painter,
    title: String,
    body: String,
    modifier: Modifier = Modifier,
    action: (@Composable () -> Unit)? = null
) {
    val palette = AidenTheme.palette
    AidenEmptyStateLayout(
        iconContent = {
            Icon(painter, contentDescription = null, tint = palette.accent, modifier = Modifier.size(24.dp))
        },
        title = title,
        body = body,
        modifier = modifier,
        action = action
    )
}

@Composable
private fun AidenEmptyStateLayout(
    iconContent: @Composable () -> Unit,
    title: String,
    body: String,
    modifier: Modifier = Modifier,
    action: (@Composable () -> Unit)? = null
) {
    val palette = AidenTheme.palette
    Column(
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 28.dp, vertical = 48.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center
    ) {
        Surface(
            shape = CircleShape,
            color = MaterialTheme.colorScheme.surfaceContainerLow,
            modifier = Modifier.size(56.dp)
        ) {
            Box(contentAlignment = Alignment.Center) {
                iconContent()
            }
        }
        Spacer(Modifier.height(18.dp))
        Text(
            text = title,
            style = MaterialTheme.typography.titleLarge,
            color = palette.foreground,
            textAlign = TextAlign.Center
        )
        Spacer(Modifier.height(6.dp))
        Text(
            text = body,
            style = MaterialTheme.typography.bodyMedium,
            color = palette.secondary,
            textAlign = TextAlign.Center
        )
        if (action != null) {
            Spacer(Modifier.height(18.dp))
            Row { action() }
        }
    }
}
