package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoBootstrap
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoIds
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoLaunch
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoLiveVoiceAudio
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoLiveVoiceTransport
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoScenario
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceCallState
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceCaption
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceFailureKind
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoicePhase
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceSpeaker
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceUiPhase
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceFailureStringRes
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceScreenState
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairingIdentity
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatSummaryActivity
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationStack
import sbtbiswas.AidenOnTheGo.navigation.AidenScreen
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferences
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceStatus
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import java.time.Instant

class AidenPhase4IntegrationTest {
    private val fixedNow = Instant.parse("2026-12-29T12:00:00Z")

    private fun installation(instanceId: String, name: String) = AidenInstallation(
        instanceId = instanceId,
        deviceId = "device-$instanceId",
        name = name,
        endpoint = "https://$instanceId.aiden.local/api/aiden/v1",
        serverSpkiSha256 = "sha256/test-$instanceId",
        deviceCapabilities = listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.CHAT_WRITE),
        serverCapabilities = listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.CHAT_WRITE),
        createdAt = fixedNow
    )

    private fun hostSummary(
        instanceId: String,
        name: String,
        connectionState: AidenConnectionState,
        chats: List<AidenChatSummary> = emptyList(),
        needsYouCount: Int = 0,
        activeRunCount: Int = 0
    ) = AidenHostSummaryState(
        instanceId = instanceId,
        installation = installation(instanceId, name),
        pairing = AidenPairingIdentity(instanceId, "device-$instanceId", fixedNow),
        connectionState = connectionState,
        connectionIssue = null,
        serverInfo = null,
        workspaces = emptyList(),
        chats = chats,
        bots = emptyList(),
        needsYouCount = needsYouCount,
        activeRunCount = activeRunCount
    )

    private fun chatSummary(instanceId: String, title: String, updatedAt: Instant) = AidenChatSummary(
        id = "chat_$instanceId",
        workspaceId = "workspace_app",
        title = title,
        titlePending = false,
        createdAt = fixedNow,
        updatedAt = updatedAt,
        revision = "rev_1",
        activity = AidenChatSummaryActivity.ACTIVE,
        rowStateWire = "working"
    )

    @Test
    fun liveVoiceCallStateMapsEveryPhaseAndControlIntoTheScreenModel() {
        val expectedPhases = mapOf(
            AidenLiveVoicePhase.IDLE to AidenLiveVoiceUiPhase.IDLE,
            AidenLiveVoicePhase.CONNECTING to AidenLiveVoiceUiPhase.CONNECTING,
            AidenLiveVoicePhase.LISTENING to AidenLiveVoiceUiPhase.LISTENING,
            AidenLiveVoicePhase.THINKING to AidenLiveVoiceUiPhase.THINKING,
            AidenLiveVoicePhase.SPEAKING to AidenLiveVoiceUiPhase.SPEAKING,
            AidenLiveVoicePhase.RECONNECTING to AidenLiveVoiceUiPhase.RECONNECTING,
            AidenLiveVoicePhase.ENDED to AidenLiveVoiceUiPhase.ENDED,
            AidenLiveVoicePhase.ERROR to AidenLiveVoiceUiPhase.ERROR
        )
        for ((callPhase, screenPhase) in expectedPhases) {
            val mapped = aidenLiveVoiceScreenState(
                AidenLiveVoiceCallState(phase = callPhase),
                isDemoMode = false
            )
            assertEquals(screenPhase, mapped.phase)
            assertEquals(callPhase.isLive, mapped.phase.isLive)
        }

        val callState = AidenLiveVoiceCallState(
            phase = AidenLiveVoicePhase.SPEAKING,
            sessionId = "live_session",
            targetTitle = "Design review",
            machineName = "Studio Mac",
            isMuted = true,
            isSpeakerphoneOn = false,
            isPushToTalk = true,
            micLevel = 0.25f,
            speakerLevel = 0.75f,
            captions = listOf(
                AidenLiveVoiceCaption(1, AidenLiveVoiceSpeaker.USER, "Summarize the build", true, fixedNow),
                AidenLiveVoiceCaption(2, AidenLiveVoiceSpeaker.ASSISTANT, "Tests passed", false, fixedNow)
            ),
            elapsedSeconds = 42,
            errorMessage = "Connection lost",
            canRetry = false
        )

        val mapped = aidenLiveVoiceScreenState(
            state = callState,
            isDemoMode = true,
            isPushToTalkPressed = true
        )

        assertEquals(AidenLiveVoiceUiPhase.SPEAKING, mapped.phase)
        assertEquals("Design review", mapped.targetTitle)
        assertEquals("Studio Mac", mapped.machineName)
        assertTrue(mapped.isMuted)
        assertFalse(mapped.isSpeakerphoneOn)
        assertTrue(mapped.isPushToTalk)
        assertTrue(mapped.isPushToTalkPressed)
        assertTrue(mapped.isDemoMode)
        assertEquals(42L, mapped.elapsedSeconds)
        assertEquals(0.25f, mapped.micLevel, 0f)
        assertEquals(0.75f, mapped.speakerLevel, 0f)
        assertEquals("Connection lost", mapped.errorMessage)
        assertFalse(mapped.canRetry)
        assertEquals(2, mapped.captions.size)
        assertEquals("1", mapped.captions[0].id)
        assertTrue(mapped.captions[0].isUser)
        assertTrue(mapped.captions[0].isFinal)
        assertEquals("Summarize the build", mapped.captions[0].text)
        assertEquals("2", mapped.captions[1].id)
        assertFalse(mapped.captions[1].isUser)
        assertFalse(mapped.captions[1].isFinal)
        assertEquals("Tests passed", mapped.captions[1].text)

        val released = aidenLiveVoiceScreenState(callState, isDemoMode = false, isPushToTalkPressed = false)
        assertFalse(released.isPushToTalkPressed)
        val notPushToTalk = aidenLiveVoiceScreenState(
            callState.copy(isPushToTalk = false),
            isDemoMode = false,
            isPushToTalkPressed = true
        )
        assertFalse(notPushToTalk.isPushToTalkPressed)
    }

    @Test
    fun liveVoiceAutoStartIsNeverPersistedInSavedState() {
        val screen = AidenScreen.LiveVoice(
            instanceId = "studio",
            chatId = "chat-1",
            botId = "bot-1",
            autoStart = true
        )
        val token = screen.stateKey
        assertEquals("live-voice|i=studio|c=chat-1|b=bot-1", token)
        val restored = AidenNavigationStack.decode(listOf(token)).current as AidenScreen.LiveVoice
        assertFalse(restored.autoStart)
        assertEquals(screen.copy(autoStart = false), restored)

        val stack = AidenNavigationStack.Root.push(screen).push(AidenScreen.Usage)
        val liveVoice = stack.entries.first { it is AidenScreen.LiveVoice } as AidenScreen.LiveVoice
        assertFalse("pushing another screen clears the one-shot Live Voice start", liveVoice.autoStart)
    }

    @Test
    fun liveVoiceFailureKindsMapEveryKindToALocalizedStringResource() {
        val expected = mapOf(
            AidenLiveVoiceFailureKind.NONE to R.string.live_voice_ended_default,
            AidenLiveVoiceFailureKind.PERMISSION_DENIED to R.string.live_voice_permission_blocked,
            AidenLiveVoiceFailureKind.MICROPHONE_UNAVAILABLE to R.string.live_voice_error_mic_unavailable,
            AidenLiveVoiceFailureKind.CONNECTION_LOST to R.string.live_voice_error_connection_lost,
            AidenLiveVoiceFailureKind.MICROPHONE_STOPPED to R.string.live_voice_error_mic_stopped,
            AidenLiveVoiceFailureKind.NOT_CONNECTED to R.string.live_voice_error_not_connected,
            AidenLiveVoiceFailureKind.UNAVAILABLE to R.string.live_voice_error_unavailable,
            AidenLiveVoiceFailureKind.REVOKED to R.string.live_voice_error_revoked,
            AidenLiveVoiceFailureKind.START_FAILED to R.string.live_voice_error_start_failed,
            AidenLiveVoiceFailureKind.TIME_LIMIT to R.string.live_voice_ended_time_limit,
            AidenLiveVoiceFailureKind.HOST_ENDED to R.string.live_voice_ended_host,
            AidenLiveVoiceFailureKind.AUDIO_INTERRUPTED to R.string.live_voice_error_audio_interrupted
        )
        assertEquals(AidenLiveVoiceFailureKind.entries.toSet(), expected.keys)
        for (kind in AidenLiveVoiceFailureKind.entries) {
            val resource = aidenLiveVoiceFailureStringRes(kind)
            assertTrue("$kind must map to a valid resource", resource != 0)
            assertEquals(expected[kind], resource)
        }
    }

    @Test
    fun liveVoiceScreenStateUsesTypedFailureCopyAndKeepsServerMessages() {
        val typed = aidenLiveVoiceScreenState(
            AidenLiveVoiceCallState(
                phase = AidenLiveVoicePhase.ERROR,
                failureKind = AidenLiveVoiceFailureKind.CONNECTION_LOST
            ),
            isDemoMode = false
        )
        assertEquals(R.string.live_voice_error_connection_lost, typed.statusDetailRes)
        assertNull(typed.errorMessage)

        val serverMessage = aidenLiveVoiceScreenState(
            AidenLiveVoiceCallState(
                phase = AidenLiveVoicePhase.ERROR,
                failureKind = AidenLiveVoiceFailureKind.START_FAILED,
                errorMessage = "Model is not ready."
            ),
            isDemoMode = false
        )
        assertNull(serverMessage.statusDetailRes)
        assertEquals("Model is not ready.", serverMessage.errorMessage)
    }

    @Test
    fun widgetSnapshotEqualityIgnoresUpdatedAtEpochMs() {
        val hosts = listOf(
            hostSummary(
                instanceId = "studio",
                name = "Studio Mac",
                connectionState = AidenConnectionState.CONNECTED,
                chats = listOf(chatSummary("studio", "Payroll", fixedNow))
            )
        )
        val preferences = AidenNotificationPreferences(hideSensitiveOnLockScreen = false)
        val first = buildAidenWidgetSnapshot(
            hostStates = hosts,
            preferences = preferences,
            nowEpochMs = 1_760_000_000_000L
        )
        val second = buildAidenWidgetSnapshot(
            hostStates = hosts,
            preferences = preferences,
            nowEpochMs = 1_760_000_999_000L
        )
        assertFalse("different observation times carry different timestamps", first == second)

        val projected = aidenWidgetSnapshotForEquality(hosts, preferences = preferences)
        assertEquals(0L, projected.updatedAtEpochMs)
        assertEquals(projected, first.copy(updatedAtEpochMs = 0L))
        assertEquals(projected, second.copy(updatedAtEpochMs = 0L))
        assertEquals(
            "identical content projects to equal snapshots",
            aidenWidgetSnapshotForEquality(hosts, preferences = preferences),
            projected
        )
    }

    @Test
    fun widgetSnapshotAggregatesMultiHostCountsAndRedactsWhenLockScreenPrivacyIsOn() {
        val sensitiveTitle = "Payroll for /Users/alice/Secret"
        val studioChat = chatSummary("studio", sensitiveTitle, fixedNow.plusSeconds(60))
        val newerLaptopChat = chatSummary("laptop", "Laptop notes", fixedNow.plusSeconds(120))
        val hosts = listOf(
            hostSummary(
                instanceId = "studio",
                name = "Studio Mac",
                connectionState = AidenConnectionState.CONNECTED,
                chats = listOf(studioChat),
                needsYouCount = 1,
                activeRunCount = 2
            ),
            hostSummary(
                instanceId = "laptop",
                name = "MacBook Pro",
                connectionState = AidenConnectionState.OFFLINE,
                chats = listOf(newerLaptopChat),
                needsYouCount = 2,
                activeRunCount = 3
            )
        )

        val visible = buildAidenWidgetSnapshot(
            hostStates = hosts,
            preferences = AidenNotificationPreferences(hideSensitiveOnLockScreen = false),
            nowEpochMs = 1_760_000_000_000L
        )
        assertEquals(2, visible.pairedComputerCount)
        assertEquals(1, visible.onlineComputerCount)
        assertEquals(3, visible.needsYouCount)
        assertEquals(5, visible.activeRunCount)
        assertEquals("Laptop notes", visible.headline)
        assertEquals("MacBook Pro", visible.detail)
        assertEquals("laptop", visible.topChatInstanceId)
        assertEquals("chat_laptop", visible.topChatId)
        assertFalse(visible.redactSensitiveText)
        assertEquals(1_760_000_000_000L, visible.updatedAtEpochMs)

        val redacted = buildAidenWidgetSnapshot(
            hostStates = hosts,
            preferences = AidenNotificationPreferences(hideSensitiveOnLockScreen = true),
            nowEpochMs = 1_760_000_001_000L
        )
        assertTrue(redacted.redactSensitiveText)
        assertEquals(2, redacted.pairedComputerCount)
        assertEquals(1, redacted.onlineComputerCount)
        assertEquals(3, redacted.needsYouCount)
        assertEquals(5, redacted.activeRunCount)
        assertNull(redacted.headline)
        assertNull(redacted.detail)
        assertNull(redacted.topChatInstanceId)
        assertNull(redacted.topChatId)

        val empty = buildAidenWidgetSnapshot(
            hostStates = emptyList(),
            preferences = AidenNotificationPreferences(hideSensitiveOnLockScreen = true),
            nowEpochMs = 1_760_000_002_000L
        )
        assertEquals(0, empty.pairedComputerCount)
        assertEquals(0, empty.onlineComputerCount)
        assertEquals(0, empty.needsYouCount)
        assertEquals(0, empty.activeRunCount)
        assertNull(empty.headline)
        assertNull(empty.detail)
        assertTrue(empty.redactSensitiveText)
    }

    @Test
    fun demoLiveVoiceScenarioCreatesFreshScriptedPairsWithoutTouchingHardware() = runBlocking {
        val session = AidenDemoBootstrap.start(AidenDemoLaunch(AidenDemoScenario.LIVE_VOICE), fixedNow)
        val first = session.createLiveVoicePair()
        val second = session.createLiveVoicePair()

        assertNotNull(first)
        assertNotNull(second)
        val (firstTransport, firstAudio) = first!!
        val (secondTransport, secondAudio) = second!!
        assertTrue(firstTransport is AidenDemoLiveVoiceTransport)
        assertTrue(firstAudio is AidenDemoLiveVoiceAudio)
        assertNotSame(firstTransport, secondTransport)
        assertNotSame(firstAudio, secondAudio)

        val status = firstTransport.checkAvailability()
        assertTrue(status is AidenLiveVoiceStatus.Available)
        val started = firstTransport.startSession()
        assertEquals(AidenDemoIds.LIVE_VOICE_SESSION_ID, started.sessionId)
        assertTrue(started.camera)
    }
}
