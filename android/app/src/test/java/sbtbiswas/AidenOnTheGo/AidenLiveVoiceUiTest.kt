package sbtbiswas.AidenOnTheGo

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.config.AidenThemeCatalog
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceMicrophoneAccess
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceScreenActions
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceScreenState
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceUiCaption
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceUiPhase
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenCanOfferLiveVoice
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenFormatLiveVoiceDuration
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceCaptionSpeakerRes
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceCaptionText
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceMicrophoneAccess
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceOrbAppearance
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceShowsStartCard
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceStatusDetailResFor
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceStatusDetailResForMessage
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceStatusLabelRes
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceSubtitle
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceTerminalDetailRes
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceVisibleCaptions
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import java.time.Instant

/** Pure UI-layer behavior for the Live Voice call screen, orb and entry gate. */
class AidenLiveVoiceUiTest {
    private fun installation(
        deviceCapabilities: List<AidenRemoteCapability> = listOf(AidenRemoteCapability.LIVE_VOICE),
        serverCapabilities: List<AidenRemoteCapability>? = listOf(AidenRemoteCapability.LIVE_VOICE)
    ) = AidenInstallation(
        instanceId = "inst_live_voice",
        deviceId = "device_live_voice",
        name = "Studio Mac",
        endpoint = "https://studio-mac.local/api/aiden/v1",
        serverSpkiSha256 = "sha256/test",
        deviceCapabilities = deviceCapabilities,
        serverCapabilities = serverCapabilities,
        createdAt = Instant.parse("2026-11-27T12:00:00Z")
    )

    private fun server(
        capabilities: List<AidenRemoteCapability> = listOf(AidenRemoteCapability.LIVE_VOICE),
        serverCapabilities: List<AidenRemoteCapability>? = listOf(AidenRemoteCapability.LIVE_VOICE)
    ) = AidenServer(
        instanceId = "inst_live_voice",
        name = "Studio Mac",
        capabilities = capabilities,
        serverCapabilities = serverCapabilities
    )

    @Test
    fun durationFormatsMinutesThenHours() {
        assertEquals("00:00", aidenFormatLiveVoiceDuration(0))
        assertEquals("00:42", aidenFormatLiveVoiceDuration(42))
        assertEquals("00:59", aidenFormatLiveVoiceDuration(59))
        assertEquals("01:00", aidenFormatLiveVoiceDuration(60))
        assertEquals("59:59", aidenFormatLiveVoiceDuration(3_599))
        assertEquals("1:00:00", aidenFormatLiveVoiceDuration(3_600))
        assertEquals("1:01:01", aidenFormatLiveVoiceDuration(3_661))
        assertEquals("10:00:00", aidenFormatLiveVoiceDuration(36_000))
    }

    @Test
    fun durationClampsNegativeSeconds() {
        assertEquals("00:00", aidenFormatLiveVoiceDuration(-1))
        assertEquals("00:00", aidenFormatLiveVoiceDuration(Long.MIN_VALUE))
    }

    @Test
    fun statusLabelFollowsPhaseAndMute() {
        assertEquals(
            R.string.live_voice_status_connecting,
            aidenLiveVoiceStatusLabelRes(AidenLiveVoiceUiPhase.IDLE, isMuted = false)
        )
        assertEquals(
            R.string.live_voice_status_connecting,
            aidenLiveVoiceStatusLabelRes(AidenLiveVoiceUiPhase.CONNECTING, isMuted = true)
        )
        assertEquals(
            R.string.live_voice_status_reconnecting,
            aidenLiveVoiceStatusLabelRes(AidenLiveVoiceUiPhase.RECONNECTING, isMuted = false)
        )
        assertEquals(
            R.string.live_voice_status_listening,
            aidenLiveVoiceStatusLabelRes(AidenLiveVoiceUiPhase.LISTENING, isMuted = false)
        )
        assertEquals(
            R.string.live_voice_status_thinking,
            aidenLiveVoiceStatusLabelRes(AidenLiveVoiceUiPhase.THINKING, isMuted = false)
        )
        assertEquals(
            R.string.live_voice_status_speaking,
            aidenLiveVoiceStatusLabelRes(AidenLiveVoiceUiPhase.SPEAKING, isMuted = false)
        )
        for (phase in listOf(
            AidenLiveVoiceUiPhase.LISTENING,
            AidenLiveVoiceUiPhase.THINKING,
            AidenLiveVoiceUiPhase.SPEAKING
        )) {
            assertEquals(
                R.string.live_voice_status_muted,
                aidenLiveVoiceStatusLabelRes(phase, isMuted = true)
            )
        }
        assertEquals(
            R.string.live_voice_status_ended,
            aidenLiveVoiceStatusLabelRes(AidenLiveVoiceUiPhase.ENDED, isMuted = true)
        )
        assertEquals(
            R.string.live_voice_status_error,
            aidenLiveVoiceStatusLabelRes(AidenLiveVoiceUiPhase.ERROR, isMuted = true)
        )
        assertEquals(
            R.string.live_voice_status_ready,
            aidenLiveVoiceStatusLabelRes(
                AidenLiveVoiceUiPhase.IDLE,
                isMuted = false,
                isReadyToStart = true
            )
        )
    }

    @Test
    fun subtitleUsesVoiceAndMachineNameWithoutRepeatingTitle() {
        val format = "Voice · %1\$s"
        val subtitle = aidenLiveVoiceSubtitle(
            subtitle = "",
            machineName = " Studio Mac ",
            format = format
        )
        assertEquals("Voice · Studio Mac", subtitle)
        assertFalse(subtitle.contains("Design review"))
        assertEquals(
            "Design review",
            aidenLiveVoiceSubtitle(" Design review ", "Studio Mac", format)
        )
        assertEquals("", aidenLiveVoiceSubtitle("  ", "  ", format))
    }

    @Test
    fun idleReadyStateOffersStartCardOnlyInRealModeWithMicrophone() {
        assertTrue(
            aidenLiveVoiceShowsStartCard(
                phase = AidenLiveVoiceUiPhase.IDLE,
                isDemoMode = false,
                isReadyToStart = true,
                micAllowed = true
            )
        )
        assertFalse(
            aidenLiveVoiceShowsStartCard(
                phase = AidenLiveVoiceUiPhase.IDLE,
                isDemoMode = true,
                isReadyToStart = true,
                micAllowed = true
            )
        )
        assertFalse(
            aidenLiveVoiceShowsStartCard(
                phase = AidenLiveVoiceUiPhase.IDLE,
                isDemoMode = false,
                isReadyToStart = false,
                micAllowed = true
            )
        )
        assertFalse(
            aidenLiveVoiceShowsStartCard(
                phase = AidenLiveVoiceUiPhase.IDLE,
                isDemoMode = false,
                isReadyToStart = true,
                micAllowed = false
            )
        )
        assertFalse(
            aidenLiveVoiceShowsStartCard(
                phase = AidenLiveVoiceUiPhase.CONNECTING,
                isDemoMode = false,
                isReadyToStart = true,
                micAllowed = true
            )
        )
        val state = AidenLiveVoiceScreenState()
        assertNull(state.statusDetailRes)
        assertFalse(state.isReadyToStart)
        assertNull(AidenLiveVoiceScreenActions().onStartCall)
    }

    @Test
    fun statusDetailResolvesLocalizedErrorsAndReasons() {
        assertEquals(
            R.string.live_voice_error_connection_lost,
            aidenLiveVoiceStatusDetailResFor("connection_lost")
        )
        assertEquals(
            R.string.live_voice_error_mic_stopped,
            aidenLiveVoiceStatusDetailResFor("mic_stopped")
        )
        assertEquals(
            R.string.live_voice_error_mic_unavailable,
            aidenLiveVoiceStatusDetailResFor("mic_unavailable")
        )
        assertEquals(
            R.string.live_voice_error_not_connected,
            aidenLiveVoiceStatusDetailResFor("not_connected")
        )
        assertEquals(
            R.string.live_voice_error_unavailable,
            aidenLiveVoiceStatusDetailResFor("unavailable")
        )
        assertEquals(
            R.string.live_voice_error_revoked,
            aidenLiveVoiceStatusDetailResFor("revoked")
        )
        assertEquals(
            R.string.live_voice_error_start_failed,
            aidenLiveVoiceStatusDetailResFor("start_failed")
        )
        assertEquals(
            R.string.live_voice_error_audio_interrupted,
            aidenLiveVoiceStatusDetailResFor("audio_interrupted")
        )
        assertEquals(
            R.string.live_voice_ended_time_limit,
            aidenLiveVoiceStatusDetailResFor("time_limit")
        )
        assertEquals(
            R.string.live_voice_ended_host,
            aidenLiveVoiceStatusDetailResFor("host_stopped")
        )
        assertNull(aidenLiveVoiceStatusDetailResFor("user"))

        assertEquals(
            R.string.live_voice_error_connection_lost,
            aidenLiveVoiceStatusDetailResForMessage("The connection to your computer was lost.")
        )
        assertEquals(
            R.string.live_voice_error_start_failed,
            aidenLiveVoiceStatusDetailResForMessage("Your computer couldn't start the call.")
        )
        assertEquals(
            R.string.live_voice_ended_time_limit,
            aidenLiveVoiceTerminalDetailRes(
                phase = AidenLiveVoiceUiPhase.ENDED,
                statusDetailRes = R.string.live_voice_ended_time_limit,
                errorMessage = "raw reason"
            )
        )
        assertNull(
            aidenLiveVoiceTerminalDetailRes(
                phase = AidenLiveVoiceUiPhase.ERROR,
                statusDetailRes = null,
                errorMessage = "A custom failure"
            )
        )
        assertEquals(
            R.string.live_voice_error_default,
            aidenLiveVoiceTerminalDetailRes(
                phase = AidenLiveVoiceUiPhase.ERROR,
                statusDetailRes = null,
                errorMessage = null
            )
        )
        assertEquals(
            R.string.live_voice_ended_default,
            aidenLiveVoiceTerminalDetailRes(
                phase = AidenLiveVoiceUiPhase.ENDED,
                statusDetailRes = null,
                errorMessage = " "
            )
        )
    }

    @Test
    fun liveVoiceIsOfferedOnlyOnlineWithNegotiatedGrantAndCurrentOffer() {
        val granted = installation()
        val liveServer = server()

        assertTrue(aidenCanOfferLiveVoice(granted, liveServer, isOnline = true))
        // No /server answer yet: the persisted negotiated grant still gates the pill.
        assertTrue(aidenCanOfferLiveVoice(granted, server = null, isOnline = true))

        assertFalse(aidenCanOfferLiveVoice(granted, liveServer, isOnline = false))
        assertFalse(aidenCanOfferLiveVoice(null, liveServer, isOnline = true))
        // The phone never asked for live:voice or the Mac never granted it.
        assertFalse(
            aidenCanOfferLiveVoice(
                installation(
                    deviceCapabilities = emptyList(),
                    serverCapabilities = listOf(AidenRemoteCapability.LIVE_VOICE)
                ),
                liveServer,
                isOnline = true
            )
        )
        // Device grant survives, but the persisted server grant is absent.
        assertFalse(
            aidenCanOfferLiveVoice(
                installation(
                    deviceCapabilities = listOf(AidenRemoteCapability.LIVE_VOICE),
                    serverCapabilities = null
                ),
                liveServer,
                isOnline = true
            )
        )
        // Current /server no longer includes live:voice in its grant list.
        assertFalse(
            aidenCanOfferLiveVoice(
                granted,
                server(
                    capabilities = emptyList(),
                    serverCapabilities = listOf(AidenRemoteCapability.LIVE_VOICE)
                ),
                isOnline = true
            )
        )
        // Current /server no longer advertises live:voice.
        assertFalse(
            aidenCanOfferLiveVoice(
                granted,
                server(
                    capabilities = listOf(AidenRemoteCapability.LIVE_VOICE),
                    serverCapabilities = null
                ),
                isOnline = true
            )
        )
    }

    @Test
    fun microphoneAccessFallsBackToSettingsOnlyAfterBlockedRationale() {
        assertEquals(
            AidenLiveVoiceMicrophoneAccess.GRANTED,
            aidenLiveVoiceMicrophoneAccess(granted = true, askedBefore = false, showRationale = false)
        )
        assertEquals(
            AidenLiveVoiceMicrophoneAccess.REQUESTABLE,
            aidenLiveVoiceMicrophoneAccess(granted = false, askedBefore = false, showRationale = false)
        )
        assertEquals(
            AidenLiveVoiceMicrophoneAccess.REQUESTABLE,
            aidenLiveVoiceMicrophoneAccess(granted = false, askedBefore = true, showRationale = true)
        )
        assertEquals(
            AidenLiveVoiceMicrophoneAccess.BLOCKED,
            aidenLiveVoiceMicrophoneAccess(granted = false, askedBefore = true, showRationale = false)
        )
    }

    @Test
    fun visibleCaptionsDropBlanksAndKeepNewestWithinLimit() {
        val captions = listOf(
            AidenLiveVoiceUiCaption("1", isUser = true, text = "One"),
            AidenLiveVoiceUiCaption("", isUser = true, text = "Missing id"),
            AidenLiveVoiceUiCaption("2", isUser = false, text = "   "),
            AidenLiveVoiceUiCaption("3", isUser = false, text = "Two"),
            AidenLiveVoiceUiCaption("4", isUser = true, text = "Three"),
            AidenLiveVoiceUiCaption("5", isUser = false, text = "Four", isFinal = false),
            AidenLiveVoiceUiCaption("6", isUser = true, text = "Five")
        )

        assertEquals(listOf("3", "4", "5", "6"), aidenLiveVoiceVisibleCaptions(captions).map { it.id })
        assertEquals(listOf("5", "6"), aidenLiveVoiceVisibleCaptions(captions, limit = 2).map { it.id })
        assertTrue(aidenLiveVoiceVisibleCaptions(captions, limit = 0).isEmpty())
        assertTrue(aidenLiveVoiceVisibleCaptions(emptyList()).isEmpty())
    }

    @Test
    fun captionTextTrimsAndTruncatesWithLocalizedEllipsis() {
        assertEquals("hello", aidenLiveVoiceCaptionText("  hello  ", "…", maxCharacters = 20))
        assertEquals("", aidenLiveVoiceCaptionText("   ", "…", maxCharacters = 20))
        assertEquals("hello", aidenLiveVoiceCaptionText("hello", "…", maxCharacters = 5))
        assertEquals("abc…", aidenLiveVoiceCaptionText("abcdefgh", "…", maxCharacters = 4))
        assertEquals("hi…", aidenLiveVoiceCaptionText("hi there", "…", maxCharacters = 4))
        assertEquals("…", aidenLiveVoiceCaptionText("abcdefgh", "…", maxCharacters = 1))
        assertEquals("", aidenLiveVoiceCaptionText("abcdefgh", "…", maxCharacters = 0))
    }

    @Test
    fun captionSpeakerResourcesMapUserAndAssistant() {
        assertEquals(R.string.live_voice_speaker_you, aidenLiveVoiceCaptionSpeakerRes(isUser = true))
        assertEquals(R.string.live_voice_speaker_aiden, aidenLiveVoiceCaptionSpeakerRes(isUser = false))
    }

    @Test
    fun orbAppearanceMapsEveryPhaseAcrossAllThemePresets() {
        val presets = AidenThemePresetID.entries.filterNot { it.isDynamic }
        for (preset in presets) {
            for (isDark in listOf(false, true)) {
                val palette = AidenThemeCatalog.palette(preset, isDark)

                val listening = aidenLiveVoiceOrbAppearance(AidenLiveVoiceUiPhase.LISTENING, isMuted = false, palette = palette)
                assertEquals(palette.activity, listening.primary)
                assertEquals(palette.accent, listening.secondary)

                val speaking = aidenLiveVoiceOrbAppearance(AidenLiveVoiceUiPhase.SPEAKING, isMuted = false, palette = palette)
                assertEquals(palette.accent, speaking.primary)
                assertEquals(palette.success, speaking.secondary)

                val thinking = aidenLiveVoiceOrbAppearance(AidenLiveVoiceUiPhase.THINKING, isMuted = false, palette = palette)
                assertEquals(palette.activity, thinking.primary)
                assertEquals(palette.accent, thinking.secondary)

                val muted = aidenLiveVoiceOrbAppearance(AidenLiveVoiceUiPhase.LISTENING, isMuted = true, palette = palette)
                assertEquals(palette.secondary, muted.primary)
                assertEquals(palette.secondary, muted.secondary)

                val error = aidenLiveVoiceOrbAppearance(AidenLiveVoiceUiPhase.ERROR, isMuted = false, palette = palette)
                assertEquals(palette.danger, error.primary)
                assertEquals(palette.danger, error.secondary)

                // Mute is a live-call state; a failed call keeps its danger hue.
                val failedMuted = aidenLiveVoiceOrbAppearance(AidenLiveVoiceUiPhase.ERROR, isMuted = true, palette = palette)
                assertEquals(palette.danger, failedMuted.primary)

                assertTrue(thinking.tempo < listening.tempo)
                assertTrue(speaking.reactivity > thinking.reactivity)
                assertTrue(muted.reactivity <= thinking.reactivity)
            }
        }
    }
}
