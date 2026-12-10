package sbtbiswas.AidenOnTheGo.features.shared

import androidx.annotation.DrawableRes
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R

/**
 * Custom navigation icons generated from ``assets/mobile-nav-icons/`` by
 * ``scripts/generate-mobile-nav-icons.py`` and shared with iOS Custom SF Symbols.
 */
enum class AidenNavIcon(
    @get:DrawableRes val filledRes: Int,
    @get:DrawableRes val outlinedRes: Int
) {
    INBOX(
        filledRes = R.drawable.ic_nav_inbox_filled,
        outlinedRes = R.drawable.ic_nav_inbox_outlined
    ),
    BOTS(
        filledRes = R.drawable.ic_nav_bots_filled,
        outlinedRes = R.drawable.ic_nav_bots_outlined
    ),
    WORKSPACES(
        filledRes = R.drawable.ic_nav_workspaces_filled,
        outlinedRes = R.drawable.ic_nav_workspaces_outlined
    );

    @DrawableRes
    fun drawableRes(selected: Boolean): Int = if (selected) filledRes else outlinedRes
}

@Composable
fun AidenNavIconGlyph(
    icon: AidenNavIcon,
    selected: Boolean,
    tint: Color,
    modifier: Modifier = Modifier,
    contentDescription: String? = null
) {
    Icon(
        painter = painterResource(icon.drawableRes(selected)),
        contentDescription = contentDescription,
        tint = tint,
        modifier = modifier.size(24.dp)
    )
}
