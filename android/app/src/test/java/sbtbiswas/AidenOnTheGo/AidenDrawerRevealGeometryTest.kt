package sbtbiswas.AidenOnTheGo

import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.geometry.Rect
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.shell.AidenDrawerGeometry
import sbtbiswas.AidenOnTheGo.features.shell.AidenPushDrawerState

class AidenDrawerRevealGeometryTest {

    @Test
    fun constantsMatchIosDrawerModel() {
        assertEquals(330f / 402f, AidenDrawerGeometry.CONCEPT_RATIO, 0.0001f)
        assertEquals(360f, AidenDrawerGeometry.MAX_WIDTH_DP, 0.0001f)
        assertEquals(56f, AidenDrawerGeometry.MIN_SLICE_DP, 0.0001f)
        assertEquals(0.25f, AidenDrawerGeometry.PARALLAX, 0.0001f)
        assertEquals(600f, AidenDrawerGeometry.FLICK_VELOCITY, 0.0001f)
        assertEquals(0.15f, AidenDrawerGeometry.COAST_TIME, 0.0001f)
        assertEquals(24f, AidenDrawerGeometry.EDGE_BAND_DP, 0.0001f)
        assertEquals(196f, AidenDrawerGeometry.MAX_SYSTEM_GESTURE_EXCLUSION_HEIGHT_DP, 0.0001f)
        assertTrue(AidenDrawerGeometry.MAX_SYSTEM_GESTURE_EXCLUSION_HEIGHT_DP < 200f)
    }

    @Test
    fun leadingEdgeExclusionRectIsBoundedCenteredAndMirroredInRtl() {
        // Tall container: capped to maxHeightPx (196dp @ 2x = 392px) and centered vertically.
        val ltr = AidenDrawerGeometry.leadingEdgeExclusionRect(
            boundsWidthPx = 800f,
            boundsHeightPx = 1600f,
            edgeBandPx = 48f,
            maxHeightPx = 392f,
            isRtl = false
        )
        assertEquals(0f, ltr.left, 0.001f)
        assertEquals(48f, ltr.right, 0.001f)
        assertEquals(604f, ltr.top, 0.001f)
        assertEquals(996f, ltr.bottom, 0.001f)
        assertEquals(392f, ltr.height, 0.001f)

        // RTL places the exclusion band on the physical right (leading) edge.
        val rtl = AidenDrawerGeometry.leadingEdgeExclusionRect(
            boundsWidthPx = 800f,
            boundsHeightPx = 1600f,
            edgeBandPx = 48f,
            maxHeightPx = 392f,
            isRtl = true
        )
        assertEquals(752f, rtl.left, 0.001f)
        assertEquals(800f, rtl.right, 0.001f)
        assertEquals(604f, rtl.top, 0.001f)
        assertEquals(996f, rtl.bottom, 0.001f)

        // Short container clamps height to available bounds.
        val short = AidenDrawerGeometry.leadingEdgeExclusionRect(
            boundsWidthPx = 300f,
            boundsHeightPx = 200f,
            edgeBandPx = 48f,
            maxHeightPx = 392f,
            isRtl = false
        )
        assertEquals(0f, short.top, 0.001f)
        assertEquals(200f, short.bottom, 0.001f)

        // Zero or negative bounds yield Rect.Zero.
        assertEquals(
            Rect.Zero,
            AidenDrawerGeometry.leadingEdgeExclusionRect(0f, 1000f, 48f, 392f)
        )
        assertEquals(
            Rect.Zero,
            AidenDrawerGeometry.leadingEdgeExclusionRect(800f, 0f, 48f, 392f)
        )
    }

    @Test
    fun widthRespectsConceptRatioMaxCapMinSliceAndLeadingInset() {
        // Concept 03 reference screen (402dp -> 330dp column, 72dp visible slice).
        assertEquals(330f, AidenDrawerGeometry.width(402f), 0.001f)
        // Large tablet / landscape caps at 360dp.
        assertEquals(360f, AidenDrawerGeometry.width(840f), 0.001f)
        assertEquals(360f, AidenDrawerGeometry.width(2000f), 0.001f)
        // Narrow container preserves at least 56dp slice (200 - 56 = 144 < round(200 * 0.8209) = 164).
        assertEquals(144f, AidenDrawerGeometry.width(200f), 0.001f)
        // Too narrow to keep minimum slice collapses cleanly to 0.
        assertEquals(0f, AidenDrawerGeometry.width(56f), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.width(40f), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.width(0f), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.width(-120f), 0.001f)

        // Leading inset (landscape cutout) is carved out before computing width.
        assertEquals(310f, AidenDrawerGeometry.width(402f, leadingInsetDp = 24f), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.width(100f, leadingInsetDp = 100f), 0.001f)
        // Negative leading inset is clamped to 0.
        assertEquals(330f, AidenDrawerGeometry.width(402f, leadingInsetDp = -16f), 0.001f)

        // Travel includes leading inset when the column is visible, and stays 0 otherwise.
        assertEquals(330f, AidenDrawerGeometry.travel(402f), 0.001f)
        assertEquals(334f, AidenDrawerGeometry.travel(402f, leadingInsetDp = 24f), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.travel(50f, leadingInsetDp = 24f), 0.001f)
    }

    @Test
    fun progressTracksDragAndClampsInLtrAndRtl() {
        assertEquals(0.5f, AidenDrawerGeometry.progress(0f, 165f, 330f, isRtl = false), 0.001f)
        assertEquals(0.5f, AidenDrawerGeometry.progress(1f, -165f, 330f, isRtl = false), 0.001f)
        assertEquals(1f, AidenDrawerGeometry.progress(0.8f, 500f, 330f, isRtl = false), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.progress(0.2f, -500f, 330f, isRtl = false), 0.001f)

        // RTL: drawer sits on the right edge, so dragging left (-X) opens it.
        assertEquals(0.5f, AidenDrawerGeometry.progress(0f, -165f, 330f, isRtl = true), 0.001f)
        assertEquals(0.5f, AidenDrawerGeometry.progress(1f, 165f, 330f, isRtl = true), 0.001f)
        assertEquals(1f, AidenDrawerGeometry.progress(0.7f, -400f, 330f, isRtl = true), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.progress(0.3f, 400f, 330f, isRtl = true), 0.001f)

        // Degenerate zero travel falls back to midpoint snap.
        assertEquals(1f, AidenDrawerGeometry.progress(0.75f, 0f, 0f), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.progress(0.25f, 0f, 0f), 0.001f)
    }

    @Test
    fun settlesOpenHonorsVelocityFlickCoastProjectionRtlAndDensity() {
        // Fast flick overrides low progress in LTR.
        assertTrue(AidenDrawerGeometry.settlesOpen(0.15f, 600f, 330f, isRtl = false))
        assertTrue(AidenDrawerGeometry.settlesOpen(0.15f, 900f, 330f, isRtl = false))
        assertFalse(AidenDrawerGeometry.settlesOpen(0.85f, -600f, 330f, isRtl = false))
        assertFalse(AidenDrawerGeometry.settlesOpen(0.85f, -900f, 330f, isRtl = false))

        // Fast flick mirrors cleanly in RTL (-velocity opens, +velocity closes).
        assertTrue(AidenDrawerGeometry.settlesOpen(0.15f, -700f, 330f, isRtl = true))
        assertFalse(AidenDrawerGeometry.settlesOpen(0.85f, 700f, 330f, isRtl = true))

        // Slow release projects 0.15s forward (coast).
        // 0.45 + 200 * 0.15 / 330 = 0.5409 >= 0.5 -> opens.
        assertTrue(AidenDrawerGeometry.settlesOpen(0.45f, 200f, 330f, isRtl = false))
        // 0.45 + 100 * 0.15 / 330 = 0.4954 < 0.5 -> closes.
        assertFalse(AidenDrawerGeometry.settlesOpen(0.45f, 100f, 330f, isRtl = false))
        // RTL coast: 0.45 + 200 * 0.15 / 330 = 0.5409 >= 0.5 when dragging left (-200).
        assertTrue(AidenDrawerGeometry.settlesOpen(0.45f, -200f, 330f, isRtl = true))

        // Density scales the dp/s flick threshold into px/s on high-DPI phones.
        // At 3x density, 600 dp/s = 1800 px/s; 700 px/s is below flick threshold and coasts to 0.15 + 700*0.15/990 = 0.256 < 0.5.
        assertFalse(AidenDrawerGeometry.settlesOpen(0.15f, 700f, 990f, isRtl = false, density = 3f))
        // At 3x density, 1800 px/s reaches flick threshold and opens even from 0.15.
        assertTrue(AidenDrawerGeometry.settlesOpen(0.15f, 1800f, 990f, isRtl = false, density = 3f))

        // Stationary midpoint & zero travel fallback.
        assertTrue(AidenDrawerGeometry.settlesOpen(0.5f, 0f, 330f))
        assertFalse(AidenDrawerGeometry.settlesOpen(0.49f, 0f, 330f))
        assertTrue(AidenDrawerGeometry.settlesOpen(0.6f, 0f, 0f))
        assertFalse(AidenDrawerGeometry.settlesOpen(0.4f, 0f, 0f))
    }

    @Test
    fun contentAndDrawerOffsetsRespectParallaxRtlAndReduceMotion() {
        // Push-aside content offset in LTR.
        assertEquals(0f, AidenDrawerGeometry.contentOffsetPx(0f, 330f, reduceMotion = false), 0.001f)
        assertEquals(165f, AidenDrawerGeometry.contentOffsetPx(0.5f, 330f, reduceMotion = false), 0.001f)
        assertEquals(330f, AidenDrawerGeometry.contentOffsetPx(1f, 330f, reduceMotion = false), 0.001f)
        // Clamps out-of-range progress.
        assertEquals(330f, AidenDrawerGeometry.contentOffsetPx(1.5f, 330f, reduceMotion = false), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.contentOffsetPx(-0.5f, 330f, reduceMotion = false), 0.001f)

        // Push-aside content offset in RTL moves left (-X).
        assertEquals(-165f, AidenDrawerGeometry.contentOffsetPx(0.5f, 330f, reduceMotion = false, isRtl = true), 0.001f)
        assertEquals(-330f, AidenDrawerGeometry.contentOffsetPx(1f, 330f, reduceMotion = false, isRtl = true), 0.001f)

        // Reduce Motion keeps main screen completely stationary.
        assertEquals(0f, AidenDrawerGeometry.contentOffsetPx(0.5f, 330f, reduceMotion = true), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.contentOffsetPx(1f, 330f, reduceMotion = true, isRtl = true), 0.001f)

        // Drawer parallax offset: -25% of width at 0f, catching up to 0f at 1f.
        assertEquals(-82.5f, AidenDrawerGeometry.drawerOffsetPx(0f, 330f, reduceMotion = false), 0.001f)
        assertEquals(-41.25f, AidenDrawerGeometry.drawerOffsetPx(0.5f, 330f, reduceMotion = false), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.drawerOffsetPx(1f, 330f, reduceMotion = false), 0.001f)
        // RTL parallax starts +25% behind right edge and catches up to 0f.
        assertEquals(82.5f, AidenDrawerGeometry.drawerOffsetPx(0f, 330f, reduceMotion = false, isRtl = true), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.drawerOffsetPx(1f, 330f, reduceMotion = false, isRtl = true), 0.001f)
        // Reduce Motion disables parallax shift so the drawer fades in place.
        assertEquals(0f, AidenDrawerGeometry.drawerOffsetPx(0f, 330f, reduceMotion = true), 0.001f)

        // Overlay drawer slides fully from -widthPx -> 0f in LTR, +widthPx -> 0f in RTL, 0f under Reduce Motion.
        assertEquals(-330f, AidenDrawerGeometry.overlayDrawerOffsetPx(0f, 330f, reduceMotion = false), 0.001f)
        assertEquals(-165f, AidenDrawerGeometry.overlayDrawerOffsetPx(0.5f, 330f, reduceMotion = false), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.overlayDrawerOffsetPx(1f, 330f, reduceMotion = false), 0.001f)
        assertEquals(330f, AidenDrawerGeometry.overlayDrawerOffsetPx(0f, 330f, reduceMotion = false, isRtl = true), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.overlayDrawerOffsetPx(0f, 330f, reduceMotion = true), 0.001f)
    }

    @Test
    fun pushDrawerStateTracksThresholdsSnapClampingAndAnimationSpecs() = runBlocking {
        val closed = AidenPushDrawerState(initialOpen = false)
        assertEquals(0f, closed.progress.value, 0.0001f)
        assertFalse(closed.isOpen)
        assertFalse(closed.isRevealed)

        closed.snapTo(0.0005f)
        assertFalse(closed.isRevealed)
        assertFalse(closed.isOpen)

        closed.snapTo(0.25f)
        assertTrue(closed.isRevealed)
        assertFalse(closed.isOpen)

        closed.snapTo(0.5f)
        assertTrue(closed.isRevealed)
        assertTrue(closed.isOpen)

        closed.snapTo(2.5f)
        assertEquals(1f, closed.progress.value, 0.0001f)
        closed.snapTo(-1f)
        assertEquals(0f, closed.progress.value, 0.0001f)

        val open = AidenPushDrawerState(initialOpen = true)
        assertEquals(1f, open.progress.value, 0.0001f)
        assertTrue(open.isOpen)
        assertTrue(open.isRevealed)

        assertEquals(320, AidenPushDrawerState.OPEN_CLOSE_DURATION_MILLIS)
        assertEquals(200, AidenPushDrawerState.REDUCE_MOTION_DURATION_MILLIS)
    }

    @Test
    fun pushDrawerDerivedStateOnlyChangesAcrossThresholds() = runBlocking {
        val state = AidenPushDrawerState(initialOpen = false)
        var openReads = 0
        var revealedReads = 0

        // Observe derivedStateOf reads inside a snapshot; intermediate progress frames that do not
        // cross REVEAL_THRESHOLD or 0.5f must not change the derived values.
        val initialOpen = Snapshot.observe(readObserver = { openReads++ }) { state.isOpen }
        val initialRevealed = Snapshot.observe(readObserver = { revealedReads++ }) { state.isRevealed }
        assertFalse(initialOpen)
        assertFalse(initialRevealed)
        assertTrue(openReads > 0)
        assertTrue(revealedReads > 0)

        state.snapTo(0.0005f)
        assertFalse(state.isRevealed)
        assertFalse(state.isOpen)

        state.snapTo(0.1f)
        assertTrue(state.isRevealed)
        assertFalse(state.isOpen)

        // Moving between 0.1f -> 0.49f keeps isRevealed=true and isOpen=false stable.
        state.snapTo(0.3f)
        assertTrue(state.isRevealed)
        assertFalse(state.isOpen)
        state.snapTo(0.49f)
        assertTrue(state.isRevealed)
        assertFalse(state.isOpen)

        // Crossing 0.5f flips isOpen to true; further increases keep both stable.
        state.snapTo(0.5f)
        assertTrue(state.isRevealed)
        assertTrue(state.isOpen)
        state.snapTo(0.95f)
        assertTrue(state.isRevealed)
        assertTrue(state.isOpen)

        // Closing back below REVEAL_THRESHOLD resets both flags cleanly.
        state.snapTo(0f)
        assertFalse(state.isRevealed)
        assertFalse(state.isOpen)
    }
}
