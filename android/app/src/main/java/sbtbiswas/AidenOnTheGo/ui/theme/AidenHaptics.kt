package sbtbiswas.AidenOnTheGo.ui.theme

import android.os.Build
import android.view.HapticFeedbackConstants
import android.view.View

/** Semantic tactile feedback for Aiden-owned interactions. */
enum class AidenHapticEvent {
    SELECTION,
    IMPACT_LIGHT,
    IMPACT_MEDIUM,
    SUCCESS,
    WARNING,
    ERROR
}

/**
 * One semantic haptic lane for Aiden-owned interactions. Native controls keep their system
 * feedback; callers emit only direct actions or authoritative outcomes. Disabled by
 * `AidenAppearanceConfig.hapticsEnabled`, and maps each event onto an Android
 * [HapticFeedbackConstants] value.
 */
class AidenHapticCenter(
    private val view: View? = null,
    private val enabled: Boolean = true
) {
    fun selection() = emit(AidenHapticEvent.SELECTION)
    fun impactLight() = emit(AidenHapticEvent.IMPACT_LIGHT)
    fun impactMedium() = emit(AidenHapticEvent.IMPACT_MEDIUM)
    fun success() = emit(AidenHapticEvent.SUCCESS)
    fun warning() = emit(AidenHapticEvent.WARNING)
    fun error() = emit(AidenHapticEvent.ERROR)

    fun emit(event: AidenHapticEvent) {
        if (!enabled) return
        val target = view ?: return
        if (!target.isHapticFeedbackEnabled) return
        target.performHapticFeedback(constantFor(event))
    }

    private fun constantFor(event: AidenHapticEvent): Int = when (event) {
        AidenHapticEvent.SELECTION -> HapticFeedbackConstants.CLOCK_TICK
        AidenHapticEvent.IMPACT_LIGHT -> HapticFeedbackConstants.VIRTUAL_KEY
        AidenHapticEvent.IMPACT_MEDIUM -> HapticFeedbackConstants.CONTEXT_CLICK
        AidenHapticEvent.SUCCESS ->
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                HapticFeedbackConstants.CONFIRM
            } else {
                HapticFeedbackConstants.VIRTUAL_KEY
            }
        AidenHapticEvent.WARNING -> HapticFeedbackConstants.LONG_PRESS
        AidenHapticEvent.ERROR ->
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                HapticFeedbackConstants.REJECT
            } else {
                HapticFeedbackConstants.LONG_PRESS
            }
    }
}
