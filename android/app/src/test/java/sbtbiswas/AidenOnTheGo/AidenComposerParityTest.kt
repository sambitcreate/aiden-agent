package sbtbiswas.AidenOnTheGo

import androidx.camera.core.CameraSelector
import androidx.compose.ui.unit.dp
import androidx.exifinterface.media.ExifInterface
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.chat.AidenAttachmentCamera
import sbtbiswas.AidenOnTheGo.features.chat.AidenAttachmentCameraAccess
import sbtbiswas.AidenOnTheGo.features.chat.AidenAttachmentCameraPermissionPolicy
import sbtbiswas.AidenOnTheGo.features.chat.AidenAttachmentCameraStatus
import sbtbiswas.AidenOnTheGo.features.chat.AidenAttachmentCardMetrics
import sbtbiswas.AidenOnTheGo.features.chat.AidenAttachmentProgressRingModel
import sbtbiswas.AidenOnTheGo.features.chat.AidenAttachmentUploadState
import sbtbiswas.AidenOnTheGo.features.chat.AidenAudioLevelMeterModel
import sbtbiswas.AidenOnTheGo.features.chat.AidenBoundedLruCache
import sbtbiswas.AidenOnTheGo.features.chat.AidenCapturedPhoto
import sbtbiswas.AidenOnTheGo.features.chat.AidenHoldToTalkTracker
import sbtbiswas.AidenOnTheGo.features.chat.AidenImageOrientation
import sbtbiswas.AidenOnTheGo.features.chat.AidenPendingAttachmentThumbnails
import sbtbiswas.AidenOnTheGo.features.chat.AidenPhotoLibrary
import sbtbiswas.AidenOnTheGo.features.chat.ComposerVoiceHoldEndAction
import sbtbiswas.AidenOnTheGo.features.chat.ComposerVoiceInputState
import sbtbiswas.AidenOnTheGo.features.chat.ComposerVoiceLevel
import sbtbiswas.AidenOnTheGo.features.chat.ComposerVoiceLevelHistory
import sbtbiswas.AidenOnTheGo.features.chat.ComposerVoiceMeter
import sbtbiswas.AidenOnTheGo.features.chat.aidenAttachmentCameraAccess
import sbtbiswas.AidenOnTheGo.features.chat.aidenCanSwitchCamera
import sbtbiswas.AidenOnTheGo.features.chat.aidenFallbackLensFacing
import sbtbiswas.AidenOnTheGo.features.chat.aidenHasMediaReadAccess
import sbtbiswas.AidenOnTheGo.features.chat.aidenMediaPermissionForSdk
import sbtbiswas.AidenOnTheGo.features.chat.aidenMediaPermissionsForSdk
import sbtbiswas.AidenOnTheGo.features.chat.composerVoiceHoldEndAction

class AidenComposerParityTest {
    // MARK: Voice metering

    @Test
    fun voiceLevelMapsRmsAndRecognizerDbFromSilenceToFullScale() {
        assertClose(1f, ComposerVoiceLevel.normalized(1f), 0.0001f)
        assertClose(0f, ComposerVoiceLevel.normalized(0f), 0.0001f)
        assertClose(0.2f, ComposerVoiceLevel.normalized(0.01f), 0.0001f, "-40 dB")
        assertClose(0f, ComposerVoiceLevel.normalized(0.001f), 0.0001f, "Below -50 dB reads as silence")
        assertClose(0f, ComposerVoiceLevel.normalized(Float.NaN), 0.0001f)
        assertTrue(ComposerVoiceLevel.normalized(0.05f) < ComposerVoiceLevel.normalized(0.2f))

        assertClose(0f, ComposerVoiceLevel.normalizedFromRecognizerRms(0f), 0.0001f)
        assertClose(0.5f, ComposerVoiceLevel.normalizedFromRecognizerRms(5f), 0.0001f)
        assertClose(1f, ComposerVoiceLevel.normalizedFromRecognizerRms(10f), 0.0001f)
        assertClose(1f, ComposerVoiceLevel.normalizedFromRecognizerRms(99f), 0.0001f)
        assertClose(0f, ComposerVoiceLevel.normalizedFromRecognizerRms(-3f), 0.0001f)
        assertClose(0f, ComposerVoiceLevel.normalizedFromRecognizerRms(Float.NaN), 0.0001f)
    }

    @Test
    fun pcmRmsAndFloatSamplesDoNotPegOnBrokenInput() {
        val alternating = shortArrayOf(Short.MAX_VALUE, Short.MIN_VALUE, Short.MAX_VALUE, Short.MIN_VALUE)
        assertClose(1f, ComposerVoiceLevel.levelOfPcm16(alternating), 0.001f)
        assertClose(0f, ComposerVoiceLevel.levelOfPcm16(shortArrayOf(0, 0, 0, 0)), 0f)
        assertClose(0f, ComposerVoiceLevel.levelOfPcm16(alternating, count = 0), 0f)

        val pcmLe = byteArrayOf(
            0xFF.toByte(), 0x7F, 0x00, 0x80.toByte(),
            0xFF.toByte(), 0x7F, 0x00, 0x80.toByte()
        )
        assertClose(1f, ComposerVoiceLevel.levelOfPcm16Le(pcmLe), 0.001f)
        assertClose(0f, ComposerVoiceLevel.levelOfPcm16Le(byteArrayOf(0, 0, 0, 0)), 0f)
        assertClose(0f, ComposerVoiceLevel.levelOfPcm16Le(byteArrayOf(1)), 0.0001f)

        assertClose(1f, ComposerVoiceLevel.rms(floatArrayOf(1f, -1f)), 0f)
        assertClose(0f, ComposerVoiceLevel.rms(floatArrayOf(Float.POSITIVE_INFINITY, 0f)), 0f)
        assertClose(0f, ComposerVoiceLevel.rms(FloatArray(0)), 0.0001f)
    }

    @Test
    fun voiceLevelHistoryKeepsOnlyTheNewestLevels() {
        var levels: List<Float> = emptyList()
        for (step in 0 until 20) {
            levels = ComposerVoiceLevelHistory.appending(step.toFloat(), levels)
        }
        assertEquals(ComposerVoiceLevelHistory.capacity, levels.size)
        assertClose(8f, levels.first(), 0.0001f)
        assertClose(19f, levels.last(), 0.0001f)
        assertEquals(listOf(0.5f), ComposerVoiceLevelHistory.appending(0.5f, emptyList()))
        assertTrue(ComposerVoiceLevelHistory.appending(Float.NaN, emptyList()).single().isNaN())
    }

    @Test
    fun audioMeterBarsClampPadAndArchLikeIos() {
        val heights = AidenAudioLevelMeterModel.barHeights(
            levels = listOf(0.9f, 2f, -1f, Float.NaN, 0.5f),
            count = 4,
            floor = 0.15f
        )
        assertEquals(listOf(1f, 0.15f, 0.15f, 0.5f), heights)
        assertEquals(
            listOf(0.15f, 0.15f, 0.5f),
            AidenAudioLevelMeterModel.barHeights(listOf(0.5f), count = 3, floor = 0.15f)
        )
        assertTrue(AidenAudioLevelMeterModel.barHeights(listOf(0.6f), count = 0).isEmpty())

        val still = AidenAudioLevelMeterModel.stillHeights(
            levels = listOf(0.8f, 0.8f, 0.8f, 0.8f, 0.8f),
            count = 5,
            floor = 0.15f
        )
        assertEquals(5, still.size)
        assertClose(0.8f, still[2], 0.0001f)
        assertClose(still[0], still[4], 0.0001f)
        assertTrue(still[0] < still[1])
        assertTrue(still[1] < still[2])
        assertTrue(
            AidenAudioLevelMeterModel.stillHeights(emptyList(), count = 3, floor = 0.15f)
                .all { it >= 0.15f }
        )
    }

    @Test
    fun voiceMeterAttacksQuicklyReleasesSlowlyAndClampsOnTheNoiseFloor() {
        val meter = ComposerVoiceMeter()
        meter.onLevel(1f, nowMs = 1_000L)
        val firstAttack = meter.snapshot.value.level
        assertTrue("first attack $firstAttack is gradual", firstAttack > 0.5f && firstAttack < 1f)
        meter.onLevel(1f, nowMs = 1_050L)
        val secondAttack = meter.snapshot.value.level
        assertTrue(secondAttack > firstAttack && secondAttack <= 1f)

        meter.onLevel(0f, nowMs = 1_100L)
        val released = meter.snapshot.value.level
        assertTrue(released in 0f..secondAttack)
        assertTrue(released < secondAttack)
        val releaseDrop = secondAttack - released
        assertTrue("release ($releaseDrop) is slower than attack", releaseDrop < secondAttack - firstAttack)

        // Values below the noise floor or non-finite input read as silence.
        val quiet = ComposerVoiceMeter()
        quiet.onLevel(0.02f, nowMs = 1_000L)
        assertClose(0f, quiet.snapshot.value.level, 0.0001f)
        quiet.onLevel(0.03f, nowMs = 1_050L)
        assertClose(0f, quiet.snapshot.value.level, 0.0001f)
        quiet.onLevel(Float.NaN, nowMs = 1_100L)
        assertClose(0f, quiet.snapshot.value.level, 0.0001f)
        quiet.onLevel(-2f, nowMs = 1_150L)
        assertClose(0f, quiet.snapshot.value.level, 0.0001f)

        // Over-range input clamps at 1 and never exceeds it.
        val loud = ComposerVoiceMeter()
        repeat(30) { step -> loud.onLevel(2f, nowMs = 1_000L + step * 50L) }
        assertTrue(loud.snapshot.value.level <= 1f)
        assertTrue(loud.snapshot.value.levels.size <= ComposerVoiceLevelHistory.capacity)

        // Recognizer and PCM entry points both feed the filter.
        val recognizer = ComposerVoiceMeter()
        recognizer.onSpeechRecognizerRms(10f, nowMs = 1_000L)
        assertTrue(recognizer.snapshot.value.level > 0.5f)
        val pcm = ComposerVoiceMeter()
        pcm.onPcm16(shortArrayOf(Short.MAX_VALUE, Short.MIN_VALUE), nowMs = 1_000L)
        assertTrue(pcm.snapshot.value.level > 0.5f)
        val pcmLe = ComposerVoiceMeter()
        pcmLe.onPcm16Le(byteArrayOf(0xFF.toByte(), 0x7F, 0x00, 0x80.toByte()), nowMs = 1_000L)
        assertTrue(pcmLe.snapshot.value.level > 0.5f)
    }

    @Test
    fun voiceMeterDecaysToIdleAndClearsOnReset() {
        val meter = ComposerVoiceMeter()
        meter.onLevel(1f, nowMs = 1_000L)
        val raised = meter.snapshot.value.level
        assertTrue(raised > 0.5f)

        meter.tick(nowMs = 1_200L)
        assertClose(raised, meter.snapshot.value.level, message = "No decay before the idle timeout")

        meter.tick(nowMs = 1_750L)
        val decaying = meter.snapshot.value.level
        assertTrue("idle decay lowers the meter", decaying < raised)
        assertTrue(decaying > 0f)

        var previous = decaying
        repeat(20) { step ->
            meter.tick(nowMs = 2_000L + step * 250L)
            val current = meter.snapshot.value.level
            assertTrue("decay never rises", current <= previous)
            previous = current
        }
        assertClose(0f, meter.snapshot.value.level, 0.0001f)
        assertTrue(meter.snapshot.value.levels.isEmpty())

        meter.onLevel(1f, nowMs = 10_000L)
        assertTrue(meter.snapshot.value.level > 0f)
        meter.reset()
        assertClose(0f, meter.snapshot.value.level, 0.0001f)
        assertTrue(meter.snapshot.value.levels.isEmpty())
    }

    // MARK: Hold-to-talk

    @Test
    fun holdToTalkTrackerSeparatesTapHoldAndSlideCancel() {
        val tap = AidenHoldToTalkTracker()
        tap.press()
        assertTrue(tap.isPressed)
        assertFalse(tap.isHolding)
        assertEquals(AidenHoldToTalkTracker.Event.TAP, tap.release())
        assertFalse(tap.isPressed)
        assertNull("Releasing twice does nothing", tap.release())

        val hold = AidenHoldToTalkTracker()
        hold.press()
        assertEquals(AidenHoldToTalkTracker.Event.HOLD_BEGAN, hold.holdTimerFired())
        assertTrue(hold.isHolding)
        assertNull("A hold begins only once", hold.holdTimerFired())
        assertEquals(AidenHoldToTalkTracker.Event.HOLD_ENDED, hold.release())
        assertFalse(hold.isHolding)

        val slideDuringHold = AidenHoldToTalkTracker()
        slideDuringHold.press()
        assertEquals(AidenHoldToTalkTracker.Event.HOLD_BEGAN, slideDuringHold.holdTimerFired())
        assertEquals(AidenHoldToTalkTracker.Event.SLIDE_TO_CANCEL, slideDuringHold.slideCancelled())
        assertFalse(slideDuringHold.isHolding)
        assertNull("A cancelled hold is discarded on release", slideDuringHold.release())

        val slideBeforeHold = AidenHoldToTalkTracker()
        slideBeforeHold.press()
        assertNull(slideBeforeHold.slideCancelled())
        assertNull("A cancelled press never begins a hold", slideBeforeHold.holdTimerFired())
        assertNull("A cancelled press is not a tap", slideBeforeHold.release())

        val again = AidenHoldToTalkTracker()
        again.press()
        assertEquals(AidenHoldToTalkTracker.Event.HOLD_BEGAN, again.holdTimerFired())
        assertEquals(AidenHoldToTalkTracker.Event.HOLD_ENDED, again.release())
        again.press()
        assertEquals(AidenHoldToTalkTracker.Event.TAP, again.release())

        // Leaving the button or moving past touch slop before the hold timer cancels the tap.
        val draggedOff = AidenHoldToTalkTracker()
        draggedOff.press()
        assertTrue(draggedOff.cancelBeforeHold())
        assertFalse(draggedOff.cancelBeforeHold())
        assertNull(draggedOff.holdTimerFired())
        assertNull(draggedOff.release())
    }

    @Test
    fun endHoldToTalkFromIdleNeverArmsPendingStop() {
        assertEquals(
            ComposerVoiceHoldEndAction.NONE,
            composerVoiceHoldEndAction(ComposerVoiceInputState.IDLE, hasRecognizer = false)
        )
        assertEquals(
            ComposerVoiceHoldEndAction.NONE,
            composerVoiceHoldEndAction(ComposerVoiceInputState.IDLE, hasRecognizer = true)
        )
        assertEquals(
            ComposerVoiceHoldEndAction.PENDING_END,
            composerVoiceHoldEndAction(ComposerVoiceInputState.PREPARING, hasRecognizer = false)
        )
        assertEquals(
            ComposerVoiceHoldEndAction.STOP,
            composerVoiceHoldEndAction(ComposerVoiceInputState.PREPARING, hasRecognizer = true)
        )
        assertEquals(
            ComposerVoiceHoldEndAction.STOP,
            composerVoiceHoldEndAction(ComposerVoiceInputState.LISTENING, hasRecognizer = false)
        )
        assertEquals(
            ComposerVoiceHoldEndAction.NONE,
            composerVoiceHoldEndAction(ComposerVoiceInputState.TRANSCRIBING, hasRecognizer = true)
        )
    }

    // MARK: Attachment cards and progress rings

    @Test
    fun attachmentCardMetricsMatchIos() {
        assertEquals(72.dp, AidenAttachmentCardMetrics.imageSide)
        assertEquals(114.dp, AidenAttachmentCardMetrics.fileWidth)
        assertEquals(72.dp, AidenAttachmentCardMetrics.fileHeight)
        assertEquals(15.dp, AidenAttachmentCardMetrics.cornerRadius)
        assertEquals(280, AidenAttachmentCardMetrics.previewMaxPixelDimension)
        assertEquals(1_440, AidenAttachmentCardMetrics.fullPreviewMaxPixelDimension)
    }

    @Test
    fun attachmentProgressRingTracksQueuedPreparingUploadingAndFailedStates() {
        assertClose(0f, AidenAttachmentProgressRingModel.trimEnd(AidenAttachmentUploadState.Ready), 0.0001f)
        assertClose(0.22f, AidenAttachmentProgressRingModel.trimEnd(AidenAttachmentUploadState.Queued), 0.0001f)
        assertClose(0.30f, AidenAttachmentProgressRingModel.trimEnd(AidenAttachmentUploadState.Preparing), 0.0001f)
        assertClose(0.10f, AidenAttachmentProgressRingModel.trimEnd(AidenAttachmentUploadState.Uploading(0.02f)), 0.0001f)
        assertClose(0.5f, AidenAttachmentProgressRingModel.trimEnd(AidenAttachmentUploadState.Uploading(0.5f)), 0.0001f)
        assertClose(1f, AidenAttachmentProgressRingModel.trimEnd(AidenAttachmentUploadState.Uploading(2f)), 0.0001f)
        assertClose(0f, AidenAttachmentProgressRingModel.trimEnd(AidenAttachmentUploadState.Failed("x")), 0.0001f)

        assertClose(0.62f, AidenAttachmentProgressRingModel.strokeOpacity(AidenAttachmentUploadState.Queued), 0.0001f)
        assertClose(1f, AidenAttachmentProgressRingModel.strokeOpacity(AidenAttachmentUploadState.Preparing), 0.0001f)
        assertClose(1f, AidenAttachmentProgressRingModel.strokeOpacity(AidenAttachmentUploadState.Uploading(0.4f)), 0.0001f)
        assertClose(1f, AidenAttachmentProgressRingModel.strokeOpacity(AidenAttachmentUploadState.Failed()), 0.0001f)

        assertFalse(AidenAttachmentProgressRingModel.isRingVisible(AidenAttachmentUploadState.Ready))
        assertTrue(AidenAttachmentProgressRingModel.isRingVisible(AidenAttachmentUploadState.Queued))
        assertTrue(AidenAttachmentProgressRingModel.isRingVisible(AidenAttachmentUploadState.Preparing))
        assertTrue(AidenAttachmentProgressRingModel.isRingVisible(AidenAttachmentUploadState.Uploading(0.4f)))
        assertFalse(AidenAttachmentProgressRingModel.isRingVisible(AidenAttachmentUploadState.Failed("x")))
        assertTrue(AidenAttachmentProgressRingModel.isFailed(AidenAttachmentUploadState.Failed()))
        assertFalse(AidenAttachmentProgressRingModel.isFailed(AidenAttachmentUploadState.Preparing))
        assertTrue(AidenAttachmentProgressRingModel.isSpinning(AidenAttachmentUploadState.Preparing))
        assertFalse(AidenAttachmentProgressRingModel.isSpinning(AidenAttachmentUploadState.Uploading(0.4f)))
    }

    @Test
    fun uploadingStateClampsAndFloorsPercentages() {
        val uploading = AidenAttachmentUploadState.Uploading(0.456f)
        assertClose(0.456f, uploading.clampedFraction, 0.0001f)
        assertEquals(45, uploading.percent)
        assertClose(1f, AidenAttachmentUploadState.Uploading(9f).clampedFraction, 0.0001f)
        assertEquals(100, AidenAttachmentUploadState.Uploading(9f).percent)
        assertClose(1f, AidenAttachmentUploadState.Uploading(Float.POSITIVE_INFINITY).clampedFraction, 0.0001f)
        assertEquals(100, AidenAttachmentUploadState.Uploading(Float.POSITIVE_INFINITY).percent)
        assertClose(0f, AidenAttachmentUploadState.Uploading(-1f).clampedFraction, 0.0001f)
        assertEquals(0, AidenAttachmentUploadState.Uploading(-1f).percent)
        assertClose(0f, AidenAttachmentUploadState.Uploading(Float.NaN).clampedFraction, 0.0001f)
        assertEquals(0, AidenAttachmentUploadState.Uploading(Float.NaN).percent)
        assertEquals("boom", AidenAttachmentUploadState.Failed("boom").message)
        assertNull(AidenAttachmentUploadState.Failed().message)
    }

    // MARK: Camera

    @Test
    fun cameraAccessPolicyMapsHardwareAndPermissionStates() {
        assertEquals(
            AidenAttachmentCameraAccess.UNAVAILABLE,
            aidenAttachmentCameraAccess(false, granted = true, askedBefore = false, showRationale = false)
        )
        assertEquals(
            AidenAttachmentCameraAccess.GRANTED,
            aidenAttachmentCameraAccess(true, granted = true, askedBefore = false, showRationale = false)
        )
        assertEquals(
            AidenAttachmentCameraAccess.REQUESTABLE,
            aidenAttachmentCameraAccess(true, granted = false, askedBefore = false, showRationale = false)
        )
        assertEquals(
            AidenAttachmentCameraAccess.REQUESTABLE,
            aidenAttachmentCameraAccess(true, granted = false, askedBefore = true, showRationale = true)
        )
        assertEquals(
            AidenAttachmentCameraAccess.BLOCKED,
            aidenAttachmentCameraAccess(true, granted = false, askedBefore = true, showRationale = false)
        )

        assertEquals(
            AidenAttachmentCameraStatus.Unavailable,
            AidenAttachmentCameraPermissionPolicy.status(false, AidenAttachmentCameraAccess.UNAVAILABLE)
        )
        assertEquals(
            AidenAttachmentCameraStatus.Configuring,
            AidenAttachmentCameraPermissionPolicy.status(true, AidenAttachmentCameraAccess.GRANTED)
        )
        assertEquals(
            AidenAttachmentCameraStatus.RequestingPermission,
            AidenAttachmentCameraPermissionPolicy.status(true, AidenAttachmentCameraAccess.REQUESTABLE)
        )
        assertEquals(
            AidenAttachmentCameraStatus.Denied,
            AidenAttachmentCameraPermissionPolicy.status(true, AidenAttachmentCameraAccess.BLOCKED)
        )
    }

    @Test
    fun capturedPhotosAreBoundedAndCompareByContent() {
        assertEquals("Camera Photo.jpg", AidenAttachmentCamera.DEFAULT_FILE_NAME)
        assertEquals("image/jpeg", AidenAttachmentCamera.MIME_TYPE)
        assertEquals(2_560, AidenAttachmentCamera.MAXIMUM_CAPTURE_DIMENSION)
        assertEquals(8 * 1_048_576, AidenAttachmentCamera.MAXIMUM_CAPTURE_BYTES)

        assertTrue(AidenAttachmentCamera.withinCaptureBounds(1920, 1080, 1_000_000))
        assertFalse(AidenAttachmentCamera.withinCaptureBounds(0, 1080, 1_000))
        assertFalse(AidenAttachmentCamera.withinCaptureBounds(1920, 0, 1_000))
        assertFalse(AidenAttachmentCamera.withinCaptureBounds(9_000, 100, 1_000))
        assertFalse(AidenAttachmentCamera.withinCaptureBounds(100, 100, 0))
        assertFalse(AidenAttachmentCamera.withinCaptureBounds(100, 100, AidenAttachmentCamera.MAXIMUM_CAPTURE_BYTES + 1))
        assertFalse(AidenAttachmentCamera.withinCaptureBounds(200, 200, 100, maxDimension = 100))
        assertTrue(AidenAttachmentCamera.withinCaptureBounds(100, 100, 100, maxDimension = 100, maxBytes = 100))

        val one = AidenCapturedPhoto(byteArrayOf(1, 2, 3))
        val two = AidenCapturedPhoto(byteArrayOf(1, 2, 3))
        val other = AidenCapturedPhoto(byteArrayOf(1, 2, 4))
        assertEquals(one, two)
        assertEquals(one.hashCode(), two.hashCode())
        assertFalse(one == other)
        assertEquals("Camera Photo.jpg", one.fileName)
        assertEquals("image/jpeg", one.mimeType)
    }

    @Test
    fun exifRotationHelperMapsOrientationAndPrefersCameraXLiveRotation() {
        assertEquals(0, AidenImageOrientation.rotationDegrees(ExifInterface.ORIENTATION_NORMAL))
        assertEquals(90, AidenImageOrientation.rotationDegrees(ExifInterface.ORIENTATION_ROTATE_90))
        assertEquals(180, AidenImageOrientation.rotationDegrees(ExifInterface.ORIENTATION_ROTATE_180))
        assertEquals(270, AidenImageOrientation.rotationDegrees(ExifInterface.ORIENTATION_ROTATE_270))
        assertEquals(0, AidenImageOrientation.rotationDegrees(ExifInterface.ORIENTATION_FLIP_HORIZONTAL))

        assertEquals(90, AidenImageOrientation.captureRotationDegrees(ExifInterface.ORIENTATION_ROTATE_90, 0))
        assertEquals(90, AidenImageOrientation.captureRotationDegrees(ExifInterface.ORIENTATION_ROTATE_90, 90))
        assertEquals(270, AidenImageOrientation.captureRotationDegrees(ExifInterface.ORIENTATION_NORMAL, 270))
        assertEquals(0, AidenImageOrientation.captureRotationDegrees(ExifInterface.ORIENTATION_NORMAL, 360))
    }

    @Test
    fun singleLensCameraFallsBackAndHidesTheFlipControl() {
        assertEquals(
            CameraSelector.LENS_FACING_FRONT,
            aidenFallbackLensFacing(CameraSelector.LENS_FACING_BACK, hasBackCamera = false, hasFrontCamera = true)
        )
        assertEquals(
            CameraSelector.LENS_FACING_BACK,
            aidenFallbackLensFacing(CameraSelector.LENS_FACING_FRONT, hasBackCamera = true, hasFrontCamera = false)
        )
        assertEquals(
            CameraSelector.LENS_FACING_FRONT,
            aidenFallbackLensFacing(CameraSelector.LENS_FACING_FRONT, hasBackCamera = true, hasFrontCamera = true)
        )
        assertEquals(
            CameraSelector.LENS_FACING_BACK,
            aidenFallbackLensFacing(CameraSelector.LENS_FACING_BACK, hasBackCamera = false, hasFrontCamera = false)
        )
        assertFalse(aidenCanSwitchCamera(hasBackCamera = false, hasFrontCamera = true))
        assertFalse(aidenCanSwitchCamera(hasBackCamera = true, hasFrontCamera = false))
        assertTrue(aidenCanSwitchCamera(hasBackCamera = true, hasFrontCamera = true))
    }

    // MARK: Quick photo strip

    @Test
    fun quickPhotoStripChoosesPermissionBySdkAndDegradesGracefully() {
        assertEquals("android.permission.READ_EXTERNAL_STORAGE", aidenMediaPermissionForSdk(32))
        assertEquals("android.permission.READ_MEDIA_IMAGES", aidenMediaPermissionForSdk(33))
        assertEquals("android.permission.READ_MEDIA_IMAGES", aidenMediaPermissionForSdk(36))
        assertEquals(
            listOf("android.permission.READ_EXTERNAL_STORAGE"),
            aidenMediaPermissionsForSdk(32)
        )
        assertEquals(
            listOf("android.permission.READ_MEDIA_IMAGES"),
            aidenMediaPermissionsForSdk(33)
        )
        assertEquals(
            listOf(
                "android.permission.READ_MEDIA_IMAGES",
                "android.permission.READ_MEDIA_VISUAL_USER_SELECTED"
            ),
            aidenMediaPermissionsForSdk(34)
        )

        assertTrue(aidenHasMediaReadAccess(32, imagePermissionGranted = false, externalPermissionGranted = true))
        assertFalse(aidenHasMediaReadAccess(32, imagePermissionGranted = true, externalPermissionGranted = false))
        assertTrue(aidenHasMediaReadAccess(33, imagePermissionGranted = true, externalPermissionGranted = false))
        assertFalse(aidenHasMediaReadAccess(33, imagePermissionGranted = false, externalPermissionGranted = true))
        assertTrue(
            aidenHasMediaReadAccess(
                sdkInt = 34,
                imagePermissionGranted = false,
                externalPermissionGranted = false,
                selectedPhotosGranted = true
            )
        )
        assertTrue(
            aidenHasMediaReadAccess(
                sdkInt = 36,
                imagePermissionGranted = true,
                externalPermissionGranted = false,
                selectedPhotosGranted = false
            )
        )
        assertFalse(
            aidenHasMediaReadAccess(
                sdkInt = 33,
                imagePermissionGranted = false,
                externalPermissionGranted = false,
                selectedPhotosGranted = true
            )
        )
        assertEquals(12, AidenPhotoLibrary.MAXIMUM_RECENT_PHOTOS)
        assertEquals(256, AidenPhotoLibrary.THUMBNAIL_PIXEL_SIZE)
    }

    @Test
    fun thumbnailCacheEvictsLeastRecentlyUsedAndRespectsByteCap() {
        val cache = AidenBoundedLruCache<String, String>(
            maximumEntries = 2,
            maximumBytes = 10,
            sizeOf = { it.length.toLong() }
        )
        assertTrue(cache.put("a", "111"))
        assertTrue(cache.put("b", "2222"))
        assertEquals("111", cache.peek("a"))
        assertTrue(cache.put("c", "33333"))
        assertNull(cache.peek("b"))
        assertEquals("111", cache.peek("a"))
        assertEquals("33333", cache.peek("c"))
        assertEquals(2, cache.size)
        assertEquals("33333", cache.evict("c"))
        assertNull(cache.peek("c"))
        assertEquals(1, cache.size)
        assertFalse(cache.put("huge", "12345678901"))

        val byteBounded = AidenBoundedLruCache<String, String>(
            maximumEntries = 5,
            maximumBytes = 6,
            sizeOf = { it.length.toLong() }
        )
        assertTrue(byteBounded.put("a", "111"))
        assertTrue(byteBounded.put("b", "2222"))
        assertNull(byteBounded.peek("a"))
        assertEquals("2222", byteBounded.peek("b"))
        assertEquals(4L, byteBounded.bytes)
        byteBounded.clear()
        assertEquals(0, byteBounded.size)
        assertEquals(0L, byteBounded.bytes)

        AidenPendingAttachmentThumbnails.evict("missing")
        AidenPendingAttachmentThumbnails.clear()
    }
    private fun assertClose(
        expected: Float,
        actual: Float,
        delta: Float = 0.0001f,
        message: String = ""
    ) {
        assertEquals(message, expected.toDouble(), actual.toDouble(), delta.toDouble())
    }

}
