package sbtbiswas.AidenOnTheGo

import android.media.AudioDeviceInfo
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.SocketPolicy
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoLiveVoice
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoLiveVoiceAudio
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoLiveVoiceTransport
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceAudioError
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceAudioIO
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceAudioRouteState
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceCallController
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceCallState
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceEngineLifecycle
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceFailureKind
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceFocusAction
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoicePhase
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoicePlaybackQueue
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceSpeaker
import sbtbiswas.AidenOnTheGo.features.livevoice.AndroidAidenLiveVoiceAudioEngine
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenHasConnectedHeadset
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenLiveVoiceFocusAction
import sbtbiswas.AidenOnTheGo.networking.AidenLiveVoiceTransport
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteLiveVoiceTransport
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceSession
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceStatus
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceWire
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorEnvelope
import sbtbiswas.AidenOnTheGo.protocol.AidenSSEParserException
import java.util.Base64
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

class AidenLiveVoiceCallControllerTest {
    private open class TestTransport : AidenLiveVoiceTransport {
        val session = AidenLiveVoiceSession(
            sessionId = "live_test_session_0000001",
            chunkMs = 40,
            maxBytesPerPost = 12_800,
            camera = true,
            maxDurationSeconds = 900
        )
        @Volatile var startError: Exception? = null
        @Volatile var startDelayMillis: Long = 0
        @Volatile var postError: Exception? = null
        val starts = AtomicInteger(0)
        val interrupts = AtomicInteger(0)
        val endedSessions = CopyOnWriteArrayList<String>()
        val posts = CopyOnWriteArrayList<ByteArray>()
        val inFlight = AtomicInteger(0)
        val mostInFlight = AtomicInteger(0)
        @Volatile private var events: Channel<AidenLiveVoiceEvent> = Channel(Channel.UNLIMITED)

        fun send(event: AidenLiveVoiceEvent) {
            events.trySend(event)
        }

        fun endStream(error: Throwable? = null) {
            if (error == null) events.close() else events.close(error)
        }

        val posted: ByteArray
            get() = posts.fold(ByteArray(0)) { acc, bytes -> acc + bytes }

        override suspend fun checkAvailability(): AidenLiveVoiceStatus =
            AidenLiveVoiceStatus.Available(camera = true, maxDurationSeconds = 900)

        override suspend fun startSession(): AidenLiveVoiceSession {
            starts.incrementAndGet()
            if (startDelayMillis > 0) delay(startDelayMillis)
            startError?.let { throw it }
            events = Channel(Channel.UNLIMITED)
            return session
        }

        override fun openEventStream(sessionId: String): Flow<AidenLiveVoiceEvent> {
            val channel = events
            return flow {
                for (event in channel) emit(event)
            }
        }

        override suspend fun sendAudioChunk(sessionId: String, pcmBytes: ByteArray) {
            val current = inFlight.incrementAndGet()
            mostInFlight.accumulateAndGet(current) { a, b -> maxOf(a, b) }
            try {
                delay(2)
                postError?.let { throw it }
                posts.add(pcmBytes.copyOf())
            } finally {
                inFlight.decrementAndGet()
            }
        }

        override suspend fun sendFrame(sessionId: String, jpeg: ByteArray) = Unit

        override suspend fun sendInterrupt(sessionId: String) {
            interrupts.incrementAndGet()
        }

        override suspend fun endSession(sessionId: String) {
            endedSessions.add(sessionId)
        }
    }

    private class TestAudio : AidenLiveVoiceAudioIO {
        private val _micLevel = MutableStateFlow(0f)
        override val micLevel: StateFlow<Float> = _micLevel.asStateFlow()
        private val _speakerLevel = MutableStateFlow(0f)
        override val speakerLevel: StateFlow<Float> = _speakerLevel.asStateFlow()
        @Volatile var startError: Exception? = null
        @Volatile var isOpen = false
        val stops = AtomicInteger(0)
        val flushes = AtomicInteger(0)
        val played = CopyOnWriteArrayList<ByteArray>()
        val mutedCalls = CopyOnWriteArrayList<Boolean>()
        val pausedCalls = CopyOnWriteArrayList<Boolean>()
        val speakerCalls = CopyOnWriteArrayList<Boolean>()
        @Volatile private var focusLostListener: (() -> Unit)? = null
        @Volatile private var focusPausedListener: ((Boolean) -> Unit)? = null
        @Volatile private var input: Channel<ByteArray> = Channel(Channel.UNLIMITED)

        override suspend fun start(): Flow<ByteArray> {
            startError?.let { throw it }
            isOpen = true
            val channel = Channel<ByteArray>(Channel.UNLIMITED)
            input = channel
            return flow {
                for (chunk in channel) emit(chunk)
            }
        }

        fun hear(bytes: ByteArray, level: Float = 0.4f) {
            _micLevel.value = level
            input.trySend(bytes)
        }

        fun speak(level: Float) {
            _speakerLevel.value = level
        }

        fun loseAudioFocus() {
            focusLostListener?.invoke()
        }

        fun setTransientAudioFocusPaused(paused: Boolean) {
            focusPausedListener?.invoke(paused)
        }

        override fun setOnAudioFocusLost(listener: (() -> Unit)?) {
            focusLostListener = listener
        }

        override fun setOnAudioFocusPausedChanged(listener: ((Boolean) -> Unit)?) {
            focusPausedListener = listener
        }

        override fun setPausedBySystem(paused: Boolean) {
            pausedCalls.add(paused)
            if (paused) {
                _micLevel.value = 0f
                _speakerLevel.value = 0f
            }
        }

        override fun stop() {
            stops.incrementAndGet()
            isOpen = false
            input.close()
            _micLevel.value = 0f
            _speakerLevel.value = 0f
        }

        override fun setMuted(muted: Boolean) {
            mutedCalls.add(muted)
            if (muted) _micLevel.value = 0f
        }

        override fun setSpeakerphone(enabled: Boolean) {
            speakerCalls.add(enabled)
        }

        override fun enqueuePlaybackPcm(pcm: ByteArray) {
            played.add(pcm.copyOf())
            _speakerLevel.value = 0.5f
        }

        override fun clearPlaybackBuffer() {
            flushes.incrementAndGet()
            _speakerLevel.value = 0f
        }
    }

    private suspend fun eventually(timeoutMillis: Long = 3_000, condition: () -> Boolean) {
        val deadline = System.nanoTime() + timeoutMillis * 1_000_000L
        while (System.nanoTime() < deadline) {
            if (condition()) return
            delay(5)
        }
        assertTrue("Timed out waiting for condition", condition())
    }

    private suspend fun readyCall(
        scope: CoroutineScope,
        transport: TestTransport,
        audio: TestAudio,
        keepAliveMillis: Long = 60_000
    ): AidenLiveVoiceCallController {
        val call = AidenLiveVoiceCallController(transport, audio, scope, keepAliveMillis)
        call.startCall(machineName = "Studio Mac", targetTitle = "Aiden")
        assertEquals(AidenLiveVoicePhase.CONNECTING, call.state.value.phase)
        eventually { transport.starts.get() == 1 && call.state.value.sessionId == transport.session.sessionId }
        transport.send(AidenLiveVoiceEvent.Ready)
        eventually { call.state.value.phase == AidenLiveVoicePhase.LISTENING }
        return call
    }

    @Test
    fun fullCallLifecycleRunsFromIdleThroughConnectingListeningSpeakingToEnded() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = AidenLiveVoiceCallController(transport, audio, scope)
        try {
            assertEquals(AidenLiveVoicePhase.IDLE, call.state.value.phase)
            call.startCall(machineName = "Studio Mac", targetTitle = "Aiden")
            assertEquals(AidenLiveVoicePhase.CONNECTING, call.state.value.phase)
            assertEquals("Studio Mac", call.state.value.machineName)
            assertEquals("Aiden", call.state.value.targetTitle)
            eventually { transport.starts.get() == 1 && call.state.value.sessionId == transport.session.sessionId }
            transport.send(AidenLiveVoiceEvent.Ready)
            eventually { call.state.value.phase == AidenLiveVoicePhase.LISTENING }

            val pcm = AidenDemoLiveVoice.tone(frames = 240, amplitude = 0.2f)
            transport.send(AidenLiveVoiceEvent.Audio(Base64.getEncoder().encodeToString(pcm)))
            eventually { call.state.value.phase == AidenLiveVoicePhase.SPEAKING && audio.played.size == 1 }
            assertArrayEquals(pcm, audio.played.first())
            eventually { call.speakerLevel.value > 0f }

            transport.send(AidenLiveVoiceEvent.Ended("time_limit", null))
            eventually { call.state.value.phase == AidenLiveVoicePhase.ENDED }
            assertEquals("time_limit", call.state.value.endedReason)
            assertEquals(AidenLiveVoiceFailureKind.TIME_LIMIT, call.state.value.failureKind)
            assertNull(call.state.value.errorMessage)
            assertFalse(call.state.value.endedByUser)
            assertTrue(call.state.value.canRetry)
            assertTrue(audio.stops.get() > 0)
            assertTrue(transport.endedSessions.isEmpty())
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun captionsStreamReplaceTheirLineAndKeepTheLatestFour() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = readyCall(scope, transport, audio)
        try {
            transport.send(AidenLiveVoiceEvent.Caption(1, "user", "What's on", false))
            eventually { call.state.value.captions.size == 1 && !call.state.value.captions[0].isFinal }
            assertEquals(AidenLiveVoiceSpeaker.USER, call.state.value.captions[0].speaker)

            transport.send(AidenLiveVoiceEvent.Caption(1, "user", "What's on today?", true))
            eventually {
                call.state.value.captions.single().isFinal &&
                    call.state.value.captions.single().text == "What's on today?"
            }
            assertEquals(AidenLiveVoicePhase.THINKING, call.state.value.phase)

            for (line in 2..6) {
                transport.send(
                    AidenLiveVoiceEvent.Caption(
                        line,
                        if (line % 2 == 0) "model" else "user",
                        "Line $line",
                        false
                    )
                )
            }
            transport.send(AidenLiveVoiceEvent.Caption(5, "user", "Line five, said in full", true))
            eventually { call.state.value.captions.any { it.id == 5 && it.isFinal } }
            assertEquals(listOf(3, 4, 5, 6), call.state.value.captions.map { it.id })
            assertEquals("Line five, said in full", call.state.value.captions.first { it.id == 5 }.text)
            assertEquals(AidenLiveVoiceSpeaker.ASSISTANT, call.state.value.captions.first { it.id == 4 }.speaker)
            call.endCall()
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun muteSendsSilenceInsteadOfMicrophoneAudioAndStopsAtTheEndOfAPost() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = readyCall(scope, transport, audio)
        try {
            call.toggleMute()
            assertTrue(call.state.value.isMuted)
            assertEquals(true, audio.mutedCalls.last())
            assertEquals(0f, call.micLevel.value)
            assertEquals(0f, call.activeLevel())

            val chunk = ByteArray(1_280) { 7 }
            repeat(4) { audio.hear(chunk) }
            eventually { transport.posts.size >= 1 }
            assertEquals(4 * 1_280, transport.posted.size)
            assertTrue("muted audio reaches the computer only as silence", transport.posted.all { it == 0.toByte() })

            call.toggleMute()
            assertFalse(call.state.value.isMuted)
            assertEquals(false, audio.mutedCalls.last())
            val unmuted = ByteArray(1_280) { 9 }
            repeat(4) { audio.hear(unmuted) }
            eventually { transport.posted.size == 8 * 1_280 }
            assertArrayEquals(
                ByteArray(4 * 1_280) { 9 },
                transport.posted.copyOfRange(4 * 1_280, 8 * 1_280)
            )
            assertEquals(1, transport.mostInFlight.get())
            for (post in transport.posts) {
                assertEquals(0, post.size % 1_280)
                assertTrue(post.size in 4 * 1_280..12_800)
            }
            call.endCall()
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun speakerphoneToggleUpdatesStateAndAudioRoute() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = readyCall(scope, transport, audio)
        try {
            assertTrue(call.state.value.isSpeakerphoneOn)
            assertEquals(true, audio.speakerCalls.last())
            call.toggleSpeakerphone()
            assertFalse(call.state.value.isSpeakerphoneOn)
            assertEquals(false, audio.speakerCalls.last())
            call.toggleSpeakerphone()
            assertTrue(call.state.value.isSpeakerphoneOn)
            assertEquals(true, audio.speakerCalls.last())
            call.endCall()
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun interruptAndServerBargeInClearPlaybackAndNotifyTransport() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = readyCall(scope, transport, audio)
        try {
            val pcm = AidenDemoLiveVoice.tone(frames = 240, amplitude = 0.2f)
            transport.send(AidenLiveVoiceEvent.Audio(Base64.getEncoder().encodeToString(pcm)))
            eventually { call.state.value.phase == AidenLiveVoicePhase.SPEAKING && audio.played.size == 1 }

            call.interrupt()
            assertEquals(AidenLiveVoicePhase.LISTENING, call.state.value.phase)
            assertEquals(1, audio.flushes.get())
            assertEquals(0f, call.speakerLevel.value)
            eventually { transport.interrupts.get() == 1 }

            transport.send(AidenLiveVoiceEvent.Audio(Base64.getEncoder().encodeToString(pcm)))
            eventually { call.state.value.phase == AidenLiveVoicePhase.SPEAKING && audio.played.size == 2 }
            transport.send(AidenLiveVoiceEvent.Interrupted)
            eventually { call.state.value.phase == AidenLiveVoicePhase.LISTENING }
            assertEquals(2, audio.flushes.get())
            call.endCall()
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun pushToTalkGatesOutgoingAudioUntilHeld() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = readyCall(scope, transport, audio)
        try {
            call.setPushToTalk(true)
            assertTrue(call.state.value.isPushToTalk)

            val gated = ByteArray(1_280) { 5 }
            repeat(4) { audio.hear(gated) }
            eventually { transport.posts.size >= 1 }
            assertEquals(4 * 1_280, transport.posted.size)
            assertTrue(transport.posted.all { it == 0.toByte() })

            call.beginPushToTalk()
            val active = ByteArray(1_280) { 6 }
            repeat(4) { audio.hear(active) }
            eventually { transport.posted.size == 8 * 1_280 }
            assertArrayEquals(
                ByteArray(4 * 1_280) { 6 },
                transport.posted.copyOfRange(4 * 1_280, 8 * 1_280)
            )

            call.endPushToTalk()
            val released = ByteArray(1_280) { 7 }
            repeat(4) { audio.hear(released) }
            eventually { transport.posted.size == 12 * 1_280 }
            assertTrue(transport.posted.copyOfRange(8 * 1_280, 12 * 1_280).all { it == 0.toByte() })
            call.endCall()
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun transportStartErrorShowsTheHostsSentenceAndAllowsRetry() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = AidenLiveVoiceCallController(transport, audio, scope)
        try {
            transport.startError = AidenRemoteClientException.Server(
                403,
                AidenRemoteErrorEnvelope.Body(
                    code = AidenRemoteErrorCode.CAPABILITY_DENIED,
                    message = "Add a Google API key on your computer to make Live calls.",
                    requestId = "req-403",
                    retryable = false
                )
            )
            call.startCall(machineName = "Studio Mac")
            eventually { call.state.value.phase == AidenLiveVoicePhase.ERROR }
            assertEquals(
                "Add a Google API key on your computer to make Live calls.",
                call.state.value.errorMessage
            )
            assertEquals(AidenLiveVoiceFailureKind.START_FAILED, call.state.value.failureKind)
            assertFalse(call.state.value.endedByUser)
            assertTrue(call.state.value.canRetry)
            assertTrue(audio.stops.get() > 0)
            assertTrue(transport.endedSessions.isEmpty())

            transport.startError = null
            call.startCall(machineName = "Studio Mac")
            assertEquals(AidenLiveVoicePhase.CONNECTING, call.state.value.phase)
            eventually { transport.starts.get() == 2 && call.state.value.sessionId == transport.session.sessionId }
            transport.send(AidenLiveVoiceEvent.Ready)
            eventually { call.state.value.phase == AidenLiveVoicePhase.LISTENING }

            transport.endStream()
            eventually { call.state.value.phase == AidenLiveVoicePhase.ERROR }
            assertNull(call.state.value.errorMessage)
            assertEquals(AidenLiveVoiceFailureKind.CONNECTION_LOST, call.state.value.failureKind)
            assertTrue(call.state.value.canRetry)
            eventually { transport.endedSessions.contains(transport.session.sessionId) }
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun deniedMicrophoneFailsBeforeReachingTheComputer() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        audio.startError = AidenLiveVoiceAudioError.PermissionDenied
        val call = AidenLiveVoiceCallController(transport, audio, scope)
        try {
            call.startCall(machineName = "Studio Mac")
            eventually { call.state.value.phase == AidenLiveVoicePhase.ERROR }
            assertNull(call.state.value.errorMessage)
            assertEquals(AidenLiveVoiceFailureKind.PERMISSION_DENIED, call.state.value.failureKind)
            assertFalse(call.state.value.endedByUser)
            assertTrue(call.state.value.canRetry)
            assertEquals(0, transport.starts.get())
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun closeTearsDownAudioAndHangsUpTheSessionOnce() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = readyCall(scope, transport, audio)
        try {
            call.close()
            assertEquals(AidenLiveVoicePhase.ENDED, call.state.value.phase)
            assertEquals("user", call.state.value.endedReason)
            assertTrue(call.state.value.endedByUser)
            assertEquals(AidenLiveVoiceFailureKind.NONE, call.state.value.failureKind)
            assertTrue(audio.stops.get() > 0)
            eventually { transport.endedSessions == listOf(transport.session.sessionId) }

            call.close()
            call.startCall(machineName = "Studio Mac")
            assertEquals(AidenLiveVoicePhase.ENDED, call.state.value.phase)
            assertEquals(1, transport.starts.get())
            assertEquals(1, transport.endedSessions.size)
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun demoModeRunsADeterministicCallWithCaptionsLevelsAndControls() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = AidenDemoLiveVoiceTransport()
        val audio = AidenDemoLiveVoiceAudio()
        val call = AidenLiveVoiceCallController(transport, audio, scope)
        try {
            call.startCall(machineName = "Studio Mac")
            eventually(6_000) { call.state.value.phase == AidenLiveVoicePhase.LISTENING }
            assertTrue(call.state.value.offersCamera)
            assertEquals("Why are phones timing out?", AidenDemoLiveVoice.QUESTION)
            assertEquals(
                "Discovery can take 8 seconds, so a 10-second limit is too tight. Want me to raise it to 30?",
                AidenDemoLiveVoice.ANSWER
            )
            eventually(6_000) {
                call.state.value.captions.any { it.id == 1 && it.text == AidenDemoLiveVoice.QUESTION && it.isFinal } &&
                    call.state.value.captions.any { it.id == 2 && it.text == AidenDemoLiveVoice.ANSWER && it.isFinal }
            }
            assertEquals(AidenLiveVoiceSpeaker.USER, call.state.value.captions.first { it.id == 1 }.speaker)
            assertEquals(AidenLiveVoiceSpeaker.ASSISTANT, call.state.value.captions.first { it.id == 2 }.speaker)
            eventually(6_000) { call.state.value.phase == AidenLiveVoicePhase.SPEAKING }
            eventually(6_000) { call.speakerLevel.value > 0f }

            call.toggleMute()
            assertTrue(call.state.value.isMuted)
            eventually { call.micLevel.value == 0f }
            assertEquals(0f, call.activeLevel())
            call.toggleMute()
            call.toggleSpeakerphone()
            assertFalse(call.state.value.isSpeakerphoneOn)

            eventually(6_000) { call.state.value.phase == AidenLiveVoicePhase.LISTENING }
            assertTrue(call.state.value.offersCamera)
            assertEquals("Why are phones timing out?", AidenDemoLiveVoice.QUESTION)
            assertEquals(
                "Discovery can take 8 seconds, so a 10-second limit is too tight. Want me to raise it to 30?",
                AidenDemoLiveVoice.ANSWER
            )
            call.interrupt()
            assertEquals(AidenLiveVoicePhase.LISTENING, call.state.value.phase)
            assertEquals(0f, call.speakerLevel.value)

            call.endCall()
            assertEquals(AidenLiveVoicePhase.ENDED, call.state.value.phase)
            assertEquals("user", call.state.value.endedReason)
            assertTrue(call.state.value.endedByUser)
            assertEquals(AidenLiveVoiceFailureKind.NONE, call.state.value.failureKind)
            assertTrue(call.state.value.canRetry)
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun demoModeCanEndAtTheComputersTimeLimit() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = AidenDemoLiveVoiceTransport(endsWithTimeLimit = true)
        val audio = AidenDemoLiveVoiceAudio()
        val call = AidenLiveVoiceCallController(transport, audio, scope)
        try {
            call.startCall(machineName = "Studio Mac")
            eventually(6_000) { call.state.value.phase == AidenLiveVoicePhase.ENDED }
            assertEquals("time_limit", call.state.value.endedReason)
            assertEquals(AidenLiveVoiceFailureKind.TIME_LIMIT, call.state.value.failureKind)
            assertNull(call.state.value.errorMessage)
            assertFalse(call.state.value.endedByUser)
            assertTrue(call.state.value.canRetry)
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun liveVoiceTransportUsesTheContractRoutesRequestsAndStrictEvents() = runBlocking {
        val server = MockWebServer()
        server.start()
        val client = AidenRemoteClient(
            endpoint = server.url("/api/aiden/v1").toString().trimEnd('/'),
            credential = "test-credential",
            customOkHttpClient = OkHttpClient.Builder().build()
        )
        val transport = AidenRemoteLiveVoiceTransport(client)
        try {
            server.enqueue(
                MockResponse().setResponseCode(200)
                    .setHeader("Content-Type", "application/json")
                    .setBody("""{"available":true,"camera":true,"maxDurationSeconds":900}""")
            )
            val status = transport.checkAvailability()
            assertEquals(AidenLiveVoiceStatus.Available(camera = true, maxDurationSeconds = 900), status)
            val statusRequest = server.takeRequest(2, TimeUnit.SECONDS)
            assertNotNull(statusRequest)
            assertEquals("GET", statusRequest!!.method)
            assertEquals("/api/aiden/v1/live", statusRequest.path)
            assertEquals("Bearer test-credential", statusRequest.getHeader("Authorization"))
            assertEquals("application/json", statusRequest.getHeader("Accept"))
            assertEquals("1", statusRequest.getHeader("Aiden-Protocol-Version"))

            val startBody =
                """{"sessionId":"live_fixture_session_000001","input":{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"chunkMs":40,"maxBytesPerPost":12800},"output":{"encoding":"pcm_s16le","sampleRate":24000,"channels":1},"camera":true,"maxDurationSeconds":900}"""
            server.enqueue(
                MockResponse().setResponseCode(201)
                    .setHeader("Content-Type", "application/json")
                    .setBody(startBody)
            )
            val session = transport.startSession()
            assertEquals("live_fixture_session_000001", session.sessionId)
            assertEquals(1_280, session.chunkMs * AidenLiveVoiceWire.INPUT_SAMPLE_RATE / 1_000 * 2)
            val startRequest = server.takeRequest(2, TimeUnit.SECONDS)!!
            assertEquals("POST", startRequest.method)
            assertEquals("/api/aiden/v1/live/sessions", startRequest.path)
            assertEquals("{}", startRequest.body.readUtf8())
            assertEquals("application/json", startRequest.getHeader("Content-Type"))

            val audio = ByteArray(1_280) { (it % 127).toByte() }
            server.enqueue(MockResponse().setResponseCode(204))
            transport.sendAudioChunk(session.sessionId, audio)
            val audioRequest = server.takeRequest(2, TimeUnit.SECONDS)!!
            assertEquals("/api/aiden/v1/live/sessions/${session.sessionId}/audio", audioRequest.path)
            assertEquals("POST", audioRequest.method)
            assertEquals("application/octet-stream", audioRequest.getHeader("Content-Type"))
            assertArrayEquals(audio, audioRequest.body.readByteArray())

            val jpeg = byteArrayOf(0xFF.toByte(), 0xD8.toByte(), 1, 2, 0xFF.toByte(), 0xD9.toByte())
            server.enqueue(MockResponse().setResponseCode(204))
            transport.sendFrame(session.sessionId, jpeg)
            val frameRequest = server.takeRequest(2, TimeUnit.SECONDS)!!
            assertEquals("/api/aiden/v1/live/sessions/${session.sessionId}/frames", frameRequest.path)
            assertEquals("image/jpeg", frameRequest.getHeader("Content-Type"))
            assertArrayEquals(jpeg, frameRequest.body.readByteArray())

            val eventsBody = buildString {
                append("data: {\"type\":\"ready\"}\n\n")
                append("event: caption\ndata: {\"type\":\"caption\",\"line\":1,\"role\":\"user\",\"text\":\"Hi\",\"final\":true}\n\n")
                append(": heartbeat\n")
                append("data: {\"type\":\"audio\",\"data\":\"AAAA\"}\n\n")
                append("data: {\"type\":\"interrupted\"}\n\n")
                append("data: {\"type\":\"turn_complete\"}\n\n")
                append("data: {\"type\":\"ended\",\"reason\":\"user\"}\n\n")
            }
            server.enqueue(
                MockResponse().setResponseCode(200)
                    .setHeader("Content-Type", "text/event-stream; charset=utf-8")
                    .setBody(eventsBody)
            )
            val events = withTimeout(3_000) { transport.openEventStream(session.sessionId).toList() }
            assertEquals(
                listOf(
                    AidenLiveVoiceEvent.Ready,
                    AidenLiveVoiceEvent.Caption(1, "user", "Hi", true),
                    AidenLiveVoiceEvent.Audio("AAAA"),
                    AidenLiveVoiceEvent.Interrupted,
                    AidenLiveVoiceEvent.TurnComplete,
                    AidenLiveVoiceEvent.Ended("user", null)
                ),
                events
            )
            val eventsRequest = server.takeRequest(2, TimeUnit.SECONDS)!!
            assertEquals("GET", eventsRequest.method)
            assertEquals("/api/aiden/v1/live/sessions/${session.sessionId}/events", eventsRequest.path)
            assertEquals("text/event-stream", eventsRequest.getHeader("Accept"))

            server.enqueue(MockResponse().setResponseCode(204))
            transport.endSession(session.sessionId)
            val endRequest = server.takeRequest(2, TimeUnit.SECONDS)!!
            assertEquals("DELETE", endRequest.method)
            assertEquals("/api/aiden/v1/live/sessions/${session.sessionId}", endRequest.path)
        } finally {
            server.shutdown()
        }
    }

    @Test
    fun liveVoiceTransportRefusesInvalidShapesAndStopsAnOpenStreamOnCancellation() = runBlocking {
        val server = MockWebServer()
        server.start()
        val startBody =
            """{"sessionId":"live_fixture_session_000001","input":{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"chunkMs":40,"maxBytesPerPost":12800},"output":{"encoding":"pcm_s16le","sampleRate":24000,"channels":1},"camera":true,"maxDurationSeconds":900}"""
        val client = AidenRemoteClient(
            endpoint = server.url("/api/aiden/v1").toString().trimEnd('/'),
            credential = "credential",
            customOkHttpClient = OkHttpClient.Builder().build()
        )
        val transport = AidenRemoteLiveVoiceTransport(client)
        try {
            server.enqueue(
                MockResponse().setResponseCode(200)
                    .setHeader("Content-Type", "application/json")
                    .setBody("""{"available":true,"camera":true,"maxDurationSeconds":900,"model":"x"}""")
            )
            val badStatus = runCatching { transport.checkAvailability() }.exceptionOrNull()
            assertTrue("expected contract refusal, got $badStatus", badStatus is AidenRemoteContractException.ProtocolViolation)
            server.takeRequest(2, TimeUnit.SECONDS)!!

            server.enqueue(
                MockResponse().setResponseCode(403)
                    .setHeader("Content-Type", "application/json")
                    .setBody("""{"error":{"code":"capability_denied","message":"Add a Google API key on your computer to make Live calls.","requestId":"req-403","retryable":false}}""")
            )
            val denied = runCatching { transport.startSession() }.exceptionOrNull()
            assertTrue(denied is AidenRemoteClientException.Server)
            denied as AidenRemoteClientException.Server
            assertEquals(403, denied.statusCode)
            assertEquals(AidenRemoteErrorCode.CAPABILITY_DENIED, denied.body.code)
            server.takeRequest(2, TimeUnit.SECONDS)!!

            val invalidAudio = runCatching { transport.sendAudioChunk("bad", ByteArray(1_280)) }.exceptionOrNull()
            assertTrue(invalidAudio is AidenRemoteClientException.InvalidResponse)
            val invalidEvents = runCatching { transport.openEventStream("bad").toList() }.exceptionOrNull()
            assertTrue(invalidEvents is AidenRemoteClientException.InvalidResponse)

            server.enqueue(
                MockResponse().setResponseCode(201)
                    .setHeader("Content-Type", "application/json")
                    .setBody(startBody)
            )
            val session = transport.startSession()
            server.takeRequest(2, TimeUnit.SECONDS)!!
            val shortAudio = runCatching { transport.sendAudioChunk(session.sessionId, ByteArray(10)) }.exceptionOrNull()
            assertTrue(shortAudio is AidenRemoteClientException.InvalidResponse)

            server.enqueue(
                MockResponse().setResponseCode(410)
                    .setHeader("Content-Type", "application/json")
                    .setBody("""{"error":{"code":"stream_gone","message":"Gone.","requestId":"req-410","retryable":false}}""")
            )
            val gone = runCatching { transport.sendAudioChunk(session.sessionId, ByteArray(1_280)) }.exceptionOrNull()
            assertTrue(gone is AidenRemoteClientException.Server)
            assertEquals(410, (gone as AidenRemoteClientException.Server).statusCode)
            server.takeRequest(2, TimeUnit.SECONDS)!!

            server.enqueue(
                MockResponse().setResponseCode(200)
                    .setHeader("Content-Type", "text/event-stream")
                    .setBody("data: {\"type\":\"tool_call\"}\n\n")
            )
            val malformed = runCatching {
                withTimeout(3_000) { transport.openEventStream(session.sessionId).toList() }
            }.exceptionOrNull()
            assertTrue("expected contract refusal, got $malformed", malformed is AidenRemoteContractException.ProtocolViolation)
            server.takeRequest(2, TimeUnit.SECONDS)!!

            val noCredential = AidenRemoteClient(
                endpoint = server.url("/api/aiden/v1").toString().trimEnd('/'),
                credential = "",
                customOkHttpClient = OkHttpClient.Builder().build()
            )
            val missing = runCatching { AidenRemoteLiveVoiceTransport(noCredential).checkAvailability() }.exceptionOrNull()
            assertTrue(missing === AidenRemoteClientException.MissingCredential)

            server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE))
            val cancelled = withTimeoutOrNull(300) {
                transport.openEventStream(session.sessionId).toList()
            }
            assertNull(cancelled)
            assertNotNull(server.takeRequest(2, TimeUnit.SECONDS))
        } finally {
            server.shutdown()
        }
    }

    @Test
    fun liveVoiceStartRejectsChunkSizesThatWouldOverflowOrDivideByZero() {
        for (chunkMs in listOf(67_108_864, 134_217_728, Int.MAX_VALUE)) {
            val body = Json.parseToJsonElement(
                """{"sessionId":"live_fixture_session_000001","input":{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"chunkMs":$chunkMs,"maxBytesPerPost":12800},"output":{"encoding":"pcm_s16le","sampleRate":24000,"channels":1},"camera":true,"maxDurationSeconds":900}"""
            ).jsonObject
            val failure = runCatching { AidenLiveVoiceWire.start(body) }.exceptionOrNull()
            assertTrue(
                "expected a contract refusal for chunkMs=$chunkMs, got $failure",
                failure is AidenRemoteContractException.ProtocolViolation
            )
        }
    }

    @Test
    fun liveVoiceEventStreamBoundsLinesAndRequires200EventStream() = runBlocking {
        val server = MockWebServer()
        server.start()
        val client = AidenRemoteClient(
            endpoint = server.url("/api/aiden/v1").toString().trimEnd('/'),
            credential = "credential",
            customOkHttpClient = OkHttpClient.Builder().build()
        )
        val transport = AidenRemoteLiveVoiceTransport(client)
        val sessionId = "live_fixture_session_000001"
        try {
            server.enqueue(
                MockResponse().setResponseCode(200)
                    .setHeader("Content-Type", "text/event-stream")
                    .setBody("x".repeat(200 * 1024))
            )
            val oversized = runCatching {
                withTimeout(3_000) { transport.openEventStream(sessionId).toList() }
            }.exceptionOrNull()
            assertTrue(
                "expected an SSE frame refusal, got $oversized",
                oversized is AidenSSEParserException.FrameTooLarge
            )
            server.takeRequest(2, TimeUnit.SECONDS)!!

            server.enqueue(
                MockResponse().setResponseCode(200)
                    .setHeader("Content-Type", "application/json")
                    .setBody("""{"ok":true}""")
            )
            val wrongType = runCatching {
                withTimeout(3_000) { transport.openEventStream(sessionId).toList() }
            }.exceptionOrNull()
            assertTrue(
                "expected an invalid response, got $wrongType",
                wrongType is AidenRemoteClientException.InvalidResponse
            )
            server.takeRequest(2, TimeUnit.SECONDS)!!

            server.enqueue(
                MockResponse().setResponseCode(204)
                    .setHeader("Content-Type", "text/event-stream")
            )
            val wrongCode = runCatching {
                withTimeout(3_000) { transport.openEventStream(sessionId).toList() }
            }.exceptionOrNull()
            assertTrue(wrongCode is AidenRemoteClientException.Server)
            assertEquals(204, (wrongCode as AidenRemoteClientException.Server).statusCode)
            server.takeRequest(2, TimeUnit.SECONDS)!!

            server.enqueue(
                MockResponse().setResponseCode(200)
                    .setHeader("Content-Type", "Text/Event-Stream; charset=utf-8")
                    .setBody("data: {\"type\":\"ready\"}\n\n")
            )
            val events = withTimeout(3_000) { transport.openEventStream(sessionId).toList() }
            assertEquals(listOf(AidenLiveVoiceEvent.Ready), events)
            assertNotNull(server.takeRequest(2, TimeUnit.SECONDS))
        } finally {
            server.shutdown()
        }
    }

    @Test
    fun liveVoiceAudioPostDecodesLargeErrorEnvelopesAndStreamEndForgetsSession() = runBlocking {
        val server = MockWebServer()
        server.start()
        val startBody =
            """{"sessionId":"live_fixture_session_000001","input":{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"chunkMs":20,"maxBytesPerPost":6400},"output":{"encoding":"pcm_s16le","sampleRate":24000,"channels":1},"camera":true,"maxDurationSeconds":900}"""
        val client = AidenRemoteClient(
            endpoint = server.url("/api/aiden/v1").toString().trimEnd('/'),
            credential = "credential",
            customOkHttpClient = OkHttpClient.Builder().build()
        )
        val transport = AidenRemoteLiveVoiceTransport(client)
        try {
            server.enqueue(
                MockResponse().setResponseCode(201)
                    .setHeader("Content-Type", "application/json")
                    .setBody(startBody)
            )
            val session = transport.startSession()
            server.takeRequest(2, TimeUnit.SECONDS)!!

            val longMessage = "Gone: " + "x".repeat(1_500)
            server.enqueue(
                MockResponse().setResponseCode(410)
                    .setHeader("Content-Type", "application/json")
                    .setBody("""{"error":{"code":"stream_gone","message":"$longMessage","requestId":"req-410","retryable":false}}""")
            )
            val gone = runCatching {
                transport.sendAudioChunk(session.sessionId, ByteArray(640))
            }.exceptionOrNull()
            assertTrue(gone is AidenRemoteClientException.Server)
            gone as AidenRemoteClientException.Server
            assertEquals(410, gone.statusCode)
            assertTrue(gone.isDecodedEnvelope)
            assertEquals(longMessage, gone.body.message)
            server.takeRequest(2, TimeUnit.SECONDS)!!

            server.enqueue(
                MockResponse().setResponseCode(200)
                    .setHeader("Content-Type", "text/event-stream")
                    .setBody("data: {\"type\":\"ended\",\"reason\":\"time_limit\"}\n\n")
            )
            val events = withTimeout(3_000) { transport.openEventStream(session.sessionId).toList() }
            assertEquals(listOf(AidenLiveVoiceEvent.Ended("time_limit", null)), events)
            server.takeRequest(2, TimeUnit.SECONDS)!!

            // The server-ended stream removed the session, so the old 640-byte chunk
            // shape no longer matches the default 1,280-byte chunk check.
            val afterEnd = runCatching {
                transport.sendAudioChunk(session.sessionId, ByteArray(640))
            }.exceptionOrNull()
            assertTrue(afterEnd is AidenRemoteClientException.InvalidResponse)
        } finally {
            server.shutdown()
        }
    }

    @Test
    fun liveVoicePlaybackQueueBuffersLongRepliesAndBoundsEviction() {
        assertEquals(12 * 1024 * 1024, AndroidAidenLiveVoiceAudioEngine.MAX_PLAYBACK_QUEUE_BYTES)
        val queue = AidenLiveVoicePlaybackQueue(AndroidAidenLiveVoiceAudioEngine.MAX_PLAYBACK_QUEUE_BYTES)

        // 60 seconds of unpaced 24 kHz mono PCM16 (48,000 B/s = 2,880,000 B) fits without dropping.
        val oneSecondChunk = ByteArray(48_000) { 1 }
        repeat(60) {
            queue.enqueue(oneSecondChunk, generation = 1L)
        }
        assertEquals(60L * 48_000L, queue.totalBytes)
        queue.clear()
        assertEquals(0L, queue.totalBytes)

        // Exceeding the 12 MiB cap evicts the oldest chunks first.
        val fourMiB = 4 * 1024 * 1024
        for (index in 0 until 4) {
            queue.enqueue(ByteArray(fourMiB) { index.toByte() }, generation = 1L)
        }
        assertEquals(AndroidAidenLiveVoiceAudioEngine.MAX_PLAYBACK_QUEUE_BYTES.toLong(), queue.totalBytes)
        val first = queue.poll()
        assertNotNull(first)
        assertEquals(1, first!!.data[0].toInt())
        val second = queue.poll()
        assertNotNull(second)
        assertEquals(2, second!!.data[0].toInt())
        val third = queue.poll()
        assertNotNull(third)
        assertEquals(3, third!!.data[0].toInt())
        assertNull(queue.poll())
        assertEquals(0L, queue.totalBytes)

        queue.enqueue(
            ByteArray(AndroidAidenLiveVoiceAudioEngine.MAX_PLAYBACK_QUEUE_BYTES + 2),
            generation = 2L
        )
        assertEquals(0L, queue.totalBytes)
        assertNull(queue.poll())
    }

    @Test
    fun audioEngineLifecycleGuardsActiveFlagByGeneration() {
        val lifecycle = AidenLiveVoiceEngineLifecycle()
        val firstGen = lifecycle.beginStart()
        assertTrue(lifecycle.isActive)
        assertTrue(lifecycle.isCurrent(firstGen))

        // Quick hang-up and retry: a superseded start() must never clear active for the new call.
        lifecycle.stop()
        assertFalse(lifecycle.isActive)
        assertFalse(lifecycle.isCurrent(firstGen))

        val secondGen = lifecycle.beginStart()
        assertTrue(lifecycle.isActive)
        assertTrue(lifecycle.isCurrent(secondGen))

        assertFalse(lifecycle.deactivateIfCurrent(firstGen))
        assertTrue(lifecycle.isActive)
        assertTrue(lifecycle.isCurrent(secondGen))

        assertTrue(lifecycle.deactivateIfCurrent(secondGen))
        assertFalse(lifecycle.isActive)
        assertFalse(lifecycle.isCurrent(secondGen))
    }

    @Test
    fun headsetDetectionAndDynamicRoutingRespectConnectedHeadsets() {
        assertFalse(aidenHasConnectedHeadset(listOf(AudioDeviceInfo.TYPE_BUILTIN_SPEAKER, AudioDeviceInfo.TYPE_BUILTIN_EARPIECE), bleHeadsetType = 26))
        assertTrue(aidenHasConnectedHeadset(listOf(AudioDeviceInfo.TYPE_WIRED_HEADSET), bleHeadsetType = null))
        assertTrue(aidenHasConnectedHeadset(listOf(AudioDeviceInfo.TYPE_WIRED_HEADPHONES), bleHeadsetType = null))
        assertTrue(aidenHasConnectedHeadset(listOf(AudioDeviceInfo.TYPE_USB_HEADSET), bleHeadsetType = null))
        assertTrue(aidenHasConnectedHeadset(listOf(AudioDeviceInfo.TYPE_BLUETOOTH_SCO), bleHeadsetType = null))
        assertTrue(aidenHasConnectedHeadset(listOf(AudioDeviceInfo.TYPE_BLUETOOTH_A2DP), bleHeadsetType = null))
        assertFalse(aidenHasConnectedHeadset(listOf(26), bleHeadsetType = null))
        assertTrue(aidenHasConnectedHeadset(listOf(26), bleHeadsetType = 26))

        // Starting with a headset already connected defaults speakerphone off and ignores the
        // controller's initial default `setSpeakerphone(true)` sync while preserving manual toggles.
        val route = AidenLiveVoiceAudioRouteState()
        route.onCallStart(headsetConnected = true)
        assertFalse(route.speakerphoneOn)
        assertFalse(route.onSetSpeakerphone(enabled = true, headsetConnected = true))
        assertFalse(route.speakerphoneOn)
        assertTrue(route.onSetSpeakerphone(enabled = true, headsetConnected = true))
        assertTrue(route.speakerphoneOn)

        // Starting without a headset defaults speakerphone on; plugging in a headset switches
        // away from speakerphone, and unplugging restores speakerphone.
        route.onCallStart(headsetConnected = false)
        assertTrue(route.speakerphoneOn)
        assertTrue(route.onHeadsetConnected())
        assertFalse(route.speakerphoneOn)
        assertTrue(route.onHeadsetDisconnected(headsetStillConnected = true))
        assertFalse(route.speakerphoneOn)
        assertTrue(route.onHeadsetDisconnected(headsetStillConnected = false))
        assertTrue(route.speakerphoneOn)

        // Starting with a headset connected and then unplugging does not unexpectedly blast speakerphone.
        route.onCallStart(headsetConnected = true)
        assertFalse(route.speakerphoneOn)
        assertTrue(route.onHeadsetDisconnected(headsetStillConnected = false))
        assertFalse(route.speakerphoneOn)
    }

    @Test
    fun audioLevelTicksUpdateDedicatedFlowsWithoutEmittingCallState() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = readyCall(scope, transport, audio)
        try {
            val emissions = CopyOnWriteArrayList<AidenLiveVoiceCallState>()
            val collector = scope.launch(Dispatchers.Unconfined) {
                call.state.collect { emissions.add(it) }
            }
            eventually { emissions.isNotEmpty() }
            val baseline = emissions.size

            audio.hear(ByteArray(1_280) { 3 }, level = 0.5f)
            eventually { call.micLevel.value == 0.5f }
            assertEquals(0.5f, call.activeLevel(), 0f)
            assertEquals(baseline, emissions.size)
            assertEquals(0f, call.state.value.micLevel)
            assertEquals(0f, call.state.value.speakerLevel)

            val pcm = AidenDemoLiveVoice.tone(frames = 240, amplitude = 0.2f)
            transport.send(AidenLiveVoiceEvent.Audio(Base64.getEncoder().encodeToString(pcm)))
            eventually { call.state.value.phase == AidenLiveVoicePhase.SPEAKING }
            eventually { call.speakerLevel.value > 0f }
            val speakingBaseline = emissions.size
            repeat(5) { index -> audio.speak(0.2f + index * 0.05f) }
            eventually { call.speakerLevel.value >= 0.4f }
            assertEquals(call.speakerLevel.value, call.activeLevel(), 0f)
            assertEquals(speakingBaseline, emissions.size)
            assertEquals(0f, call.state.value.speakerLevel)

            call.toggleMute()
            assertEquals(0f, call.activeLevel())
            collector.cancel()
            call.endCall()
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun permanentAudioFocusLossEndsTheCallWithTypedFailure() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = readyCall(scope, transport, audio)
        try {
            audio.loseAudioFocus()
            eventually { call.state.value.phase == AidenLiveVoicePhase.ERROR }
            assertEquals(AidenLiveVoiceFailureKind.AUDIO_INTERRUPTED, call.state.value.failureKind)
            assertNull(call.state.value.errorMessage)
            assertNull(call.state.value.endedReason)
            assertFalse(call.state.value.endedByUser)
            assertTrue(call.state.value.canRetry)
            assertTrue(audio.stops.get() > 0)
            eventually { transport.endedSessions.contains(transport.session.sessionId) }
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun transientAudioFocusLossPausesAndResumesCallWithoutEndingIt() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val transport = TestTransport()
        val audio = TestAudio()
        val call = readyCall(scope, transport, audio)
        try {
            assertTrue(call.state.value.offersCamera)
            assertFalse(call.state.value.isPausedBySystem)

            val pcm = AidenDemoLiveVoice.tone(frames = 240, amplitude = 0.2f)
            transport.send(AidenLiveVoiceEvent.Audio(Base64.getEncoder().encodeToString(pcm)))
            eventually { call.state.value.phase == AidenLiveVoicePhase.SPEAKING && audio.played.size == 1 }

            audio.setTransientAudioFocusPaused(true)
            eventually { call.state.value.isPausedBySystem }
            assertTrue(call.state.value.phase.isLive)
            assertEquals(AidenLiveVoicePhase.LISTENING, call.state.value.phase)
            assertEquals(0f, call.activeLevel(), 0f)
            assertEquals(true, audio.pausedCalls.last())
            assertTrue(audio.flushes.get() >= 1)

            // Incoming mic audio while paused by system is transmitted only as silence.
            repeat(4) { audio.hear(ByteArray(1_280) { 7 }, level = 0.8f) }
            eventually { transport.posts.size >= 1 }
            assertTrue(transport.posted.all { it == 0.toByte() })

            // Restoring focus resumes the call without starting a new session.
            audio.setTransientAudioFocusPaused(false)
            eventually { !call.state.value.isPausedBySystem }
            assertEquals(false, audio.pausedCalls.last())
            assertEquals(1, transport.starts.get())

            repeat(4) { audio.hear(ByteArray(1_280) { 9 }, level = 0.6f) }
            eventually { transport.posted.size == 8 * 1_280 }
            assertArrayEquals(
                ByteArray(4 * 1_280) { 9 },
                transport.posted.copyOfRange(4 * 1_280, 8 * 1_280)
            )
            call.endCall()
        } finally {
            call.close()
            scope.cancel()
        }
    }

    @Test
    fun focusActionMapsLossTransientPauseAndGainResume() {
        assertEquals(
            AidenLiveVoiceFocusAction.END,
            aidenLiveVoiceFocusAction(android.media.AudioManager.AUDIOFOCUS_LOSS, currentlyPaused = false)
        )
        assertEquals(
            AidenLiveVoiceFocusAction.PAUSE,
            aidenLiveVoiceFocusAction(android.media.AudioManager.AUDIOFOCUS_LOSS_TRANSIENT, currentlyPaused = false)
        )
        assertEquals(
            AidenLiveVoiceFocusAction.NONE,
            aidenLiveVoiceFocusAction(android.media.AudioManager.AUDIOFOCUS_LOSS_TRANSIENT, currentlyPaused = true)
        )
        assertEquals(
            AidenLiveVoiceFocusAction.RESUME,
            aidenLiveVoiceFocusAction(android.media.AudioManager.AUDIOFOCUS_GAIN, currentlyPaused = true)
        )
        assertEquals(
            AidenLiveVoiceFocusAction.NONE,
            aidenLiveVoiceFocusAction(android.media.AudioManager.AUDIOFOCUS_GAIN, currentlyPaused = false)
        )
    }

    @Test
    fun endCallDuringStartSessionAlwaysHangsUpAndStopsAudio() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val startEntered = CompletableDeferred<Unit>()
        val releaseStart = CompletableDeferred<Unit>()
        val transport = object : TestTransport() {
            override suspend fun startSession(): AidenLiveVoiceSession {
                starts.incrementAndGet()
                startEntered.complete(Unit)
                withContext(NonCancellable) { releaseStart.await() }
                return session
            }
        }
        val audio = TestAudio()
        val call = AidenLiveVoiceCallController(
            transport = transport,
            audio = audio,
            scope = scope
        )
        try {
            call.startCall(machineName = "Studio Mac")
            withTimeout(3_000) { startEntered.await() }
            call.endCall()
            releaseStart.complete(Unit)
            eventually { transport.endedSessions.contains(transport.session.sessionId) }
            assertEquals(AidenLiveVoicePhase.ENDED, call.state.value.phase)
            assertNull(call.state.value.sessionId)
            assertTrue(audio.stops.get() >= 1)
        } finally {
            releaseStart.complete(Unit)
            call.close()
            scope.cancel()
        }
    }
}
