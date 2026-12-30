package sbtbiswas.AidenOnTheGo.config

import android.content.Context
import androidx.core.content.edit
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

enum class AidenVoiceInputMode(val wireValue: String, val title: String) {
    ON_DEVICE("on-device", "On this device"),
    PAIRED_MAC("paired-mac", "Paired desktop");

    companion object {
        fun fromWireValue(value: String?): AidenVoiceInputMode =
            entries.firstOrNull { it.wireValue == value } ?: ON_DEVICE
    }
}

class AidenVoiceInputStore(context: Context, prefsName: String = PREFS_NAME) {
    private val preferences = context.applicationContext.getSharedPreferences(
        prefsName,
        Context.MODE_PRIVATE
    )
    private val _mode = MutableStateFlow(
        AidenVoiceInputMode.fromWireValue(preferences.getString(KEY_MODE, null))
    )
    val mode: StateFlow<AidenVoiceInputMode> = _mode.asStateFlow()

    fun updateMode(mode: AidenVoiceInputMode) {
        preferences.edit { putString(KEY_MODE, mode.wireValue) }
        _mode.value = mode
    }

    companion object {
        const val PREFS_NAME = "aiden_voice_input"
        private const val KEY_MODE = "mode"
    }
}
