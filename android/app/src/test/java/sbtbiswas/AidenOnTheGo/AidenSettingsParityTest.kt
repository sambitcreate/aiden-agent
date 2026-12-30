package sbtbiswas.AidenOnTheGo

import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.settings.AidenMacTranscriptionAvailability
import sbtbiswas.AidenOnTheGo.features.settings.AidenMacTranscriptionCapability
import sbtbiswas.AidenOnTheGo.features.settings.AidenMemorySettingsController
import sbtbiswas.AidenOnTheGo.features.settings.AidenMemorySettingsFailure
import sbtbiswas.AidenOnTheGo.features.settings.AidenMemorySettingsTransport
import sbtbiswas.AidenOnTheGo.features.settings.AidenNotificationCategorySummary
import sbtbiswas.AidenOnTheGo.features.settings.AidenNotificationLockScreenSummary
import sbtbiswas.AidenOnTheGo.features.settings.AidenNotificationPermissionSummary
import sbtbiswas.AidenOnTheGo.features.settings.AidenNotificationPushSummary
import sbtbiswas.AidenOnTheGo.features.settings.AidenNotificationSettingsState
import sbtbiswas.AidenOnTheGo.features.settings.AidenNotificationSettingsSummary
import sbtbiswas.AidenOnTheGo.features.settings.models
import sbtbiswas.AidenOnTheGo.features.settings.selectedModelId
import sbtbiswas.AidenOnTheGo.models.AidenMemorySettings
import sbtbiswas.AidenOnTheGo.models.AidenSpeechEngine
import sbtbiswas.AidenOnTheGo.models.AidenSpeechInputContract
import sbtbiswas.AidenOnTheGo.models.AidenSpeechModel
import sbtbiswas.AidenOnTheGo.models.AidenSpeechStatus
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorEnvelope

@OptIn(ExperimentalCoroutinesApi::class)
class AidenSettingsParityTest {
    private class FakeMemoryTransport(
        var stored: AidenMemorySettings = AidenMemorySettings(enabled = true, revision = "r1")
    ) : AidenMemorySettingsTransport {
        val reads = mutableListOf<Int>()
        val writes = mutableListOf<Pair<String, Boolean>>()
        var readGate: CompletableDeferred<Unit>? = null
        var writeGate: CompletableDeferred<Unit>? = null
        var readFailure: Throwable? = null
        var writeFailure: Throwable? = null
        var onReadStart: CompletableDeferred<Unit>? = null
        var onWriteStart: CompletableDeferred<Unit>? = null

        override suspend fun memorySettings(): AidenMemorySettings {
            reads += 1
            onReadStart?.complete(Unit)
            readGate?.await()
            readFailure?.let { throw it }
            return stored
        }

        override suspend fun updateMemorySettings(revision: String, enabled: Boolean): AidenMemorySettings {
            writes += revision to enabled
            onWriteStart?.complete(Unit)
            writeGate?.await()
            writeFailure?.let { throw it }
            stored = AidenMemorySettings(enabled = enabled, revision = "r${writes.size + 1}")
            return stored
        }
    }

    private fun serverError(
        status: Int,
        code: AidenRemoteErrorCode
    ) = AidenRemoteClientException.Server(
        statusCode = status,
        body = AidenRemoteErrorEnvelope.Body(
            code = code,
            message = "refused",
            requestId = "req_test",
            retryable = false
        )
    )

    private fun speechModel(id: String, installed: Boolean = true) = AidenSpeechModel(
        id = id,
        name = id,
        description = "$id model",
        sizeLabel = "100 MB",
        languagesLabel = "English",
        recommended = id == "small",
        installed = installed,
        download = null
    )

    private fun speechStatus(
        selected: String? = "small",
        models: List<AidenSpeechModel> = listOf(speechModel("small"), speechModel("large"))
    ) = AidenSpeechStatus(
        engine = AidenSpeechEngine(ready = true),
        selectedModelId = selected,
        models = models,
        input = AidenSpeechInputContract(
            encoding = "pcm_s16le",
            sampleRate = 16_000,
            channels = 1,
            maximumSeconds = 120,
            partialResults = true
        )
    )

    // ---------- Memory ----------

    @Test
    fun memoryLoadShowsComputerSettingAndClearsLoading() = runTest {
        val transport = FakeMemoryTransport(AidenMemorySettings(enabled = false, revision = "r4"))
        val controller = AidenMemorySettingsController(backgroundScope)

        controller.load("mac-a", transport)

        assertEquals(false, controller.state.value.isOn)
        assertEquals(AidenMemorySettings(enabled = false, revision = "r4"), controller.state.value.settings)
        assertFalse(controller.state.value.isLoading)
        assertNull(controller.state.value.failure)
    }

    @Test
    fun memoryToggleShowsAtOnceAndSavesWithRevision() = runTest {
        val transport = FakeMemoryTransport(AidenMemorySettings(enabled = true, revision = "r1"))
        val controller = AidenMemorySettingsController(backgroundScope)
        controller.load("mac-a", transport)
        assertEquals(true, controller.state.value.isOn)

        val started = CompletableDeferred<Unit>()
        val gate = CompletableDeferred<Unit>()
        transport.onWriteStart = started
        transport.writeGate = gate
        val save = controller.setEnabled(false, transport)
        assertNotNull(save)
        assertEquals("switch moves before the computer answers", false, controller.state.value.isOn)
        assertTrue(controller.state.value.isSaving)

        started.await()
        gate.complete(Unit)
        save!!.join()

        assertEquals(AidenMemorySettings(enabled = false, revision = "r2"), controller.state.value.settings)
        assertEquals(false, controller.state.value.isOn)
        assertFalse(controller.state.value.isSaving)
        assertNull(controller.state.value.failure)
        assertEquals(listOf("r1" to false), transport.writes)
    }

    @Test
    fun memoryFailedSaveRollsBackAndReportsFailure() = runTest {
        val transport = FakeMemoryTransport(AidenMemorySettings(enabled = true, revision = "r1"))
        val controller = AidenMemorySettingsController(backgroundScope)
        controller.load("mac-a", transport)
        transport.writeFailure = IOException("offline")

        controller.setEnabled(false, transport)?.join()

        assertEquals(true, controller.state.value.isOn)
        assertEquals(AidenMemorySettings(enabled = true, revision = "r1"), controller.state.value.settings)
        assertFalse(controller.state.value.isSaving)
        assertEquals(AidenMemorySettingsFailure.SAVE_FAILED, controller.state.value.failure)
    }

    @Test
    fun memoryConflictRereadsComputerSetting() = runTest {
        val transport = FakeMemoryTransport(AidenMemorySettings(enabled = true, revision = "r1"))
        val controller = AidenMemorySettingsController(backgroundScope)
        controller.load("mac-a", transport)
        transport.stored = AidenMemorySettings(enabled = false, revision = "r3")
        transport.writeFailure = serverError(409, AidenRemoteErrorCode.REVISION_CONFLICT)

        controller.setEnabled(false, transport)?.join()

        assertEquals(AidenMemorySettings(enabled = false, revision = "r3"), controller.state.value.settings)
        assertEquals(false, controller.state.value.isOn)
        assertNull(controller.state.value.failure)
        assertEquals(2, transport.reads.size)
    }

    @Test
    fun memoryConflictRereadCancellationClearsSaving() = runTest {
        val initial = AidenMemorySettings(enabled = true, revision = "r1")
        val rereadStarted = CompletableDeferred<Unit>()
        val rereadGate = CompletableDeferred<Unit>()
        var reads = 0
        val transport = object : AidenMemorySettingsTransport {
            override suspend fun memorySettings(): AidenMemorySettings {
                reads += 1
                if (reads == 1) return initial
                rereadStarted.complete(Unit)
                rereadGate.await()
                return initial
            }

            override suspend fun updateMemorySettings(revision: String, enabled: Boolean): AidenMemorySettings =
                throw serverError(409, AidenRemoteErrorCode.REVISION_CONFLICT)
        }
        val controller = AidenMemorySettingsController(backgroundScope)
        controller.load("mac-a", transport)
        val save = controller.setEnabled(false, transport)
        assertNotNull(save)
        rereadStarted.await()
        assertTrue(controller.state.value.isSaving)

        save!!.cancel()
        save.join()

        assertFalse(controller.state.value.isSaving)
        assertNull(controller.state.value.pendingEnabled)
        assertEquals(true, controller.state.value.isOn)
        assertEquals(initial, controller.state.value.settings)
    }

    @Test
    fun memorySaveNotifiesOnSavedWithConfirmedSetting() = runTest {
        val transport = FakeMemoryTransport(AidenMemorySettings(enabled = true, revision = "r1"))
        val saved = mutableListOf<AidenMemorySettings>()
        val controller = AidenMemorySettingsController(backgroundScope, onSaved = { saved += it })
        controller.load("mac-a", transport)

        controller.setEnabled(false, transport)?.join()

        assertEquals(listOf(AidenMemorySettings(enabled = false, revision = "r2")), saved)
    }

    @Test
    fun memoryConflictRereadFailureRollsBackAndReportsConflict() = runTest {
        val transport = FakeMemoryTransport(AidenMemorySettings(enabled = true, revision = "r1"))
        val controller = AidenMemorySettingsController(backgroundScope)
        controller.load("mac-a", transport)
        transport.writeFailure = serverError(409, AidenRemoteErrorCode.REVISION_CONFLICT)
        transport.readFailure = IOException("offline")

        controller.setEnabled(false, transport)?.join()

        assertEquals(AidenMemorySettings(enabled = true, revision = "r1"), controller.state.value.settings)
        assertEquals(true, controller.state.value.isOn)
        assertEquals(AidenMemorySettingsFailure.CONFLICT, controller.state.value.failure)
    }

    @Test
    fun memoryOfflineWithoutTransportReportsOffline() = runTest {
        val controller = AidenMemorySettingsController(backgroundScope)

        controller.load("mac-a", null)

        assertNull(controller.state.value.isOn)
        assertEquals(AidenMemorySettingsFailure.OFFLINE, controller.state.value.failure)
    }

    @Test
    fun memoryOfflineReadReportsOffline() = runTest {
        val transport = FakeMemoryTransport()
        transport.readFailure = IOException("offline")
        val controller = AidenMemorySettingsController(backgroundScope)

        controller.load("mac-a", transport)

        assertNull(controller.state.value.isOn)
        assertEquals(AidenMemorySettingsFailure.OFFLINE, controller.state.value.failure)
        assertFalse(controller.state.value.isLoading)
    }

    @Test
    fun memoryUnsupportedReadReportsUnsupported() = runTest {
        val missingRoute = FakeMemoryTransport()
        missingRoute.readFailure = serverError(404, AidenRemoteErrorCode.NOT_FOUND)
        val missingRouteController = AidenMemorySettingsController(backgroundScope)
        missingRouteController.load("mac-a", missingRoute)
        assertEquals(AidenMemorySettingsFailure.UNSUPPORTED, missingRouteController.state.value.failure)

        val denied = FakeMemoryTransport()
        denied.readFailure = serverError(403, AidenRemoteErrorCode.CAPABILITY_DENIED)
        val deniedController = AidenMemorySettingsController(backgroundScope)
        deniedController.load("mac-a", denied)
        assertEquals(AidenMemorySettingsFailure.UNSUPPORTED, deniedController.state.value.failure)
    }

    @Test
    fun memoryRevokedReadReportsRevoked() = runTest {
        val transport = FakeMemoryTransport()
        transport.readFailure = serverError(403, AidenRemoteErrorCode.CREDENTIAL_REVOKED)
        val controller = AidenMemorySettingsController(backgroundScope)

        controller.load("mac-a", transport)

        assertEquals(AidenMemorySettingsFailure.REVOKED, controller.state.value.failure)
    }

    @Test
    fun memoryStaleAuthorityRejectsReadResult() = runTest {
        val transport = FakeMemoryTransport(AidenMemorySettings(enabled = true, revision = "r1"))
        val controller = AidenMemorySettingsController(backgroundScope)
        var authorized = true
        val started = CompletableDeferred<Unit>()
        val gate = CompletableDeferred<Unit>()
        transport.onReadStart = started
        transport.readGate = gate

        val load = launch { controller.load("mac-a", transport) { authorized } }
        started.await()
        authorized = false
        gate.complete(Unit)
        load.join()

        assertNull(controller.state.value.settings)
        assertNull(controller.state.value.isOn)
        assertFalse(controller.state.value.isLoading)
    }

    @Test
    fun memoryStaleAuthorityRejectsSaveResult() = runTest {
        val transport = FakeMemoryTransport(AidenMemorySettings(enabled = true, revision = "r1"))
        val controller = AidenMemorySettingsController(backgroundScope)
        var authorized = true
        controller.load("mac-a", transport) { authorized }
        val started = CompletableDeferred<Unit>()
        val gate = CompletableDeferred<Unit>()
        transport.onWriteStart = started
        transport.writeGate = gate

        val save = controller.setEnabled(false, transport)
        assertNotNull(save)
        started.await()
        authorized = false
        gate.complete(Unit)
        save!!.join()

        assertEquals(AidenMemorySettings(enabled = true, revision = "r1"), controller.state.value.settings)
        assertEquals(true, controller.state.value.isOn)
        assertFalse(controller.state.value.isSaving)
    }

    @Test
    fun memoryRetryReadsAgainAfterFailure() = runTest {
        val transport = FakeMemoryTransport(AidenMemorySettings(enabled = true, revision = "r1"))
        transport.readFailure = IOException("offline")
        val controller = AidenMemorySettingsController(backgroundScope)
        controller.load("mac-a", transport)
        assertEquals(AidenMemorySettingsFailure.OFFLINE, controller.state.value.failure)

        transport.readFailure = null
        controller.retry()?.join()

        assertEquals(true, controller.state.value.isOn)
        assertNull(controller.state.value.failure)
        assertEquals(2, transport.reads.size)
    }

    // ---------- Computer transcription ----------

    @Test
    fun macTranscriptionOnlineResolvesModels() {
        val speech = speechStatus()
        val availability = AidenMacTranscriptionAvailability.resolve(
            connected = true,
            hasTranscriptionCapability = true
        )

        assertEquals(AidenMacTranscriptionAvailability.ONLINE, availability)
        assertEquals(listOf("small", "large"), availability.models(speech).map { it.id })
        assertEquals("small", availability.selectedModelId(speech))
    }

    @Test
    fun macTranscriptionOfflineResolvesWithoutModels() {
        val speech = speechStatus()
        val availability = AidenMacTranscriptionAvailability.resolve(
            connected = false,
            hasTranscriptionCapability = true
        )

        assertEquals(AidenMacTranscriptionAvailability.OFFLINE, availability)
        assertTrue(availability.models(speech).isEmpty())
        assertNull(availability.selectedModelId(speech))
    }

    @Test
    fun macTranscriptionMissingCapabilityIsNotSupported() {
        val speech = speechStatus()
        val availability = AidenMacTranscriptionAvailability.resolve(
            connected = true,
            hasTranscriptionCapability = false
        )

        assertEquals(AidenMacTranscriptionAvailability.NOT_SUPPORTED, availability)
        assertTrue(availability.models(speech).isEmpty())
        assertNull(availability.selectedModelId(speech))
    }

    @Test
    fun macTranscriptionUnsupportedRouteIsNotSupported() {
        val availability = AidenMacTranscriptionAvailability.resolve(
            connected = true,
            hasTranscriptionCapability = true,
            speechUnsupported = true
        )

        assertEquals(AidenMacTranscriptionAvailability.NOT_SUPPORTED, availability)
    }

    @Test
    fun macTranscriptionCapabilityAcceptsSpeechTokenOrBaseGrants() {
        val speechToken = AidenRemoteCapability("speech:transcribe")
        assertTrue(
            AidenMacTranscriptionCapability.hasAccess(
                listOf(speechToken),
                listOf(speechToken)
            )
        )
        assertTrue(
            AidenMacTranscriptionCapability.hasAccess(
                listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.CHAT_WRITE),
                listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.CHAT_WRITE)
            )
        )
        assertTrue(
            AidenMacTranscriptionCapability.hasAccess(
                listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.CHAT_WRITE),
                null
            )
        )
        assertFalse(
            AidenMacTranscriptionCapability.hasAccess(
                listOf(AidenRemoteCapability.SERVER_READ),
                listOf(AidenRemoteCapability.SERVER_READ)
            )
        )
    }

    // ---------- Notification summaries ----------

    @Test
    fun notificationPermissionSummaryDistinguishesOnAndOff() {
        assertEquals(
            AidenNotificationPermissionSummary.ON,
            AidenNotificationSettingsSummary.permission(notificationsEnabled = true)
        )
        assertEquals(
            AidenNotificationPermissionSummary.OFF,
            AidenNotificationSettingsSummary.permission(notificationsEnabled = false)
        )
    }

    @Test
    fun notificationLockScreenSummaryDistinguishesRedactedAndVisible() {
        assertEquals(
            AidenNotificationLockScreenSummary.REDACTED,
            AidenNotificationSettingsSummary.lockScreenPrivacy(hideSensitiveDetails = true)
        )
        assertEquals(
            AidenNotificationLockScreenSummary.VISIBLE,
            AidenNotificationSettingsSummary.lockScreenPrivacy(hideSensitiveDetails = false)
        )
    }

    @Test
    fun notificationCategorySummaryCountsEnabledCategoriesAndAllOff() {
        val allOn = AidenNotificationSettingsSummary.categories(AidenNotificationSettingsState())
        assertEquals(AidenNotificationCategorySummary(enabledCount = 4, totalCount = 4), allOn)
        assertFalse(allOn.allOff)

        val oneOff = AidenNotificationSettingsSummary.categories(
            AidenNotificationSettingsState(approvalsAndQuestions = false)
        )
        assertEquals(3, oneOff.enabledCount)
        assertFalse(oneOff.allOff)

        val allOff = AidenNotificationSettingsSummary.categories(
            AidenNotificationSettingsState(
                approvalsAndQuestions = false,
                finishedRuns = false,
                botRoutines = false,
                liveUpdates = false
            )
        )
        assertEquals(0, allOff.enabledCount)
        assertTrue(allOff.allOff)
    }

    @Test
    fun notificationPushSummaryReportsUnavailableOffAndOn() {
        assertEquals(
            AidenNotificationPushSummary.UNAVAILABLE,
            AidenNotificationSettingsSummary.pushAlerts(AidenNotificationSettingsState())
        )
        assertEquals(
            AidenNotificationPushSummary.OFF,
            AidenNotificationSettingsSummary.pushAlerts(
                AidenNotificationSettingsState(pushAlertsAvailable = true, pushAlertsEnabled = false)
            )
        )
        assertEquals(
            AidenNotificationPushSummary.ON,
            AidenNotificationSettingsSummary.pushAlerts(
                AidenNotificationSettingsState(pushAlertsAvailable = true, pushAlertsEnabled = true)
            )
        )
    }
}
