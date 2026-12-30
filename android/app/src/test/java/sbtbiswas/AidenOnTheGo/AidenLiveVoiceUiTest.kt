package sbtbiswas.AidenOnTheGo

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceConfig
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceMode
import sbtbiswas.AidenOnTheGo.config.AidenFontSize
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAvatarState
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceCallState
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceMicrophoneAccess
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoicePhase
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceScreenActions
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceScreenState
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceUiCaption
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceUiPhase
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenCanOfferLiveVoice
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenFormatLiveVoiceDuration
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceAvatarState
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceCaptionSpeakerRes
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceCaptionText
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceDarkAppearanceConfig
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceFrameTargetSize
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceInnerRingScale
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceMicrophoneAccess
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceOuterRingScale
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceShouldKeepScreenOn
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
            assertEquals(
                R.string.live_voice_status_paused_by_system,
                aidenLiveVoiceStatusLabelRes(phase, isMuted = false, isPausedBySystem = true)
            )
            assertEquals(
                R.string.live_voice_status_paused_by_system,
                aidenLiveVoiceStatusLabelRes(phase, isMuted = true, isPausedBySystem = true)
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

        assertEquals(listOf("5", "6"), aidenLiveVoiceVisibleCaptions(captions).map { it.id })
        assertEquals(listOf("3", "4", "5", "6"), aidenLiveVoiceVisibleCaptions(captions, limit = 4).map { it.id })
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
    fun avatarStateAndRingScalesMatchIosAndRespectReduceMotion() {
        assertEquals(AidenBotAvatarState.THINKING, aidenLiveVoiceAvatarState(AidenLiveVoiceUiPhase.CONNECTING))
        assertEquals(AidenBotAvatarState.THINKING, aidenLiveVoiceAvatarState(AidenLiveVoiceUiPhase.RECONNECTING))
        assertEquals(AidenBotAvatarState.THINKING, aidenLiveVoiceAvatarState(AidenLiveVoiceUiPhase.THINKING))
        assertEquals(AidenBotAvatarState.WAITING, aidenLiveVoiceAvatarState(AidenLiveVoiceUiPhase.LISTENING))
        assertEquals(AidenBotAvatarState.WRITING, aidenLiveVoiceAvatarState(AidenLiveVoiceUiPhase.SPEAKING))
        assertEquals(AidenBotAvatarState.IDLE, aidenLiveVoiceAvatarState(AidenLiveVoiceUiPhase.IDLE))
        assertEquals(AidenBotAvatarState.IDLE, aidenLiveVoiceAvatarState(AidenLiveVoiceUiPhase.ENDED))
        assertEquals(AidenBotAvatarState.IDLE, aidenLiveVoiceAvatarState(AidenLiveVoiceUiPhase.ERROR))

        assertEquals(1.08f, aidenLiveVoiceOuterRingScale(1f, reduceMotion = false), 0.0001f)
        assertEquals(1.05f, aidenLiveVoiceInnerRingScale(1f, reduceMotion = false), 0.0001f)
        assertEquals(1.04f, aidenLiveVoiceOuterRingScale(0.5f, reduceMotion = false), 0.0001f)
        assertEquals(1.025f, aidenLiveVoiceInnerRingScale(0.5f, reduceMotion = false), 0.0001f)
        assertEquals(1f, aidenLiveVoiceOuterRingScale(1f, reduceMotion = true), 0.0001f)
        assertEquals(1f, aidenLiveVoiceInnerRingScale(1f, reduceMotion = true), 0.0001f)
        assertEquals(1f, aidenLiveVoiceOuterRingScale(Float.NaN, reduceMotion = false), 0.0001f)
        assertEquals(1.08f, aidenLiveVoiceOuterRingScale(5f, reduceMotion = false), 0.0001f)
    }

    @Test
    fun darkAppearanceForcesDarkModeWhilePreservingUserPreferences() {
        val original = AidenAppearanceConfig(
            mode = AidenAppearanceMode.LIGHT,
            preset = AidenThemePresetID.MONOCHROME,
            contrast = 80,
            fontSize = AidenFontSize.LARGE,
            reduceMotion = true,
            hapticsEnabled = false
        )
        val forced = aidenLiveVoiceDarkAppearanceConfig(original)
        assertEquals(AidenAppearanceMode.DARK, forced.mode)
        assertEquals(original.preset, forced.preset)
        assertEquals(original.contrast, forced.contrast)
        assertEquals(original.fontSize, forced.fontSize)
        assertEquals(original.reduceMotion, forced.reduceMotion)
        assertEquals(original.hapticsEnabled, forced.hapticsEnabled)
    }

    @Test
    fun cameraFrameTargetSizeCapsLongSideTo1024WhileKeepingAspectRatio() {
        assertEquals(1024 to 768, aidenLiveVoiceFrameTargetSize(4032, 3024))
        assertEquals(768 to 1024, aidenLiveVoiceFrameTargetSize(3024, 4032))
        assertEquals(800 to 600, aidenLiveVoiceFrameTargetSize(800, 600))
        assertEquals(0 to 0, aidenLiveVoiceFrameTargetSize(0, 600))
    }

    @Test
    fun keepScreenOnStaysActiveOnlyDuringLiveCallPhases() {
        for (phase in listOf(
            AidenLiveVoicePhase.CONNECTING,
            AidenLiveVoicePhase.LISTENING,
            AidenLiveVoicePhase.THINKING,
            AidenLiveVoicePhase.SPEAKING,
            AidenLiveVoicePhase.RECONNECTING
        )) {
            assertTrue(
                "Expected keepScreenOn=true for $phase",
                aidenLiveVoiceShouldKeepScreenOn(AidenLiveVoiceCallState(phase = phase))
            )
        }
        assertTrue(
            aidenLiveVoiceShouldKeepScreenOn(
                AidenLiveVoiceCallState(phase = AidenLiveVoicePhase.LISTENING, isPausedBySystem = true)
            )
        )
        for (phase in listOf(
            AidenLiveVoicePhase.IDLE,
            AidenLiveVoicePhase.ENDED,
            AidenLiveVoicePhase.ERROR
        )) {
            assertFalse(
                "Expected keepScreenOn=false for $phase",
                aidenLiveVoiceShouldKeepScreenOn(AidenLiveVoiceCallState(phase = phase))
            )
        }
    }
}
