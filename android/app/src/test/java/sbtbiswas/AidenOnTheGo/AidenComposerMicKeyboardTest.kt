package sbtbiswas.AidenOnTheGo

import androidx.compose.ui.input.key.Key
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.chat.isAidenMicActivationKey

class AidenComposerMicKeyboardTest {
    @Test
    fun micActivationKeysIncludeEnterAndSpaceOnly() {
        assertTrue(isAidenMicActivationKey(Key.Enter))
        assertTrue(isAidenMicActivationKey(Key.NumPadEnter))
        assertTrue(isAidenMicActivationKey(Key.Spacebar))
        assertFalse(isAidenMicActivationKey(Key.Tab))
        assertFalse(isAidenMicActivationKey(Key.Escape))
        assertFalse(isAidenMicActivationKey(Key.DirectionRight))
        assertFalse(isAidenMicActivationKey(Key.A))
    }
}
