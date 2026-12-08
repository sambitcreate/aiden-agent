package sbtbiswas.AidenOnTheGo.features.chat

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Visuals drawn live in their chat rows: the page's height, the row's states, and the live web-view cap. */
class AidenInlineVisualTest {
    @Test
    fun theViewerReportsItsHeightAsAPositiveNumber() {
        assertEquals(
            AidenVisualBridgeMessage.Resize(412f),
            AidenVisualBridgeMessage.parse("""{"type":"resize","height":412}""")
        )
        assertEquals(
            AidenVisualBridgeMessage.Resize(96.5f),
            AidenVisualBridgeMessage.parse("""{"type":"resize","height":96.5}""")
        )
        val ignored = listOf(
            """{"type":"resize"}""",
            """{"type":"resize","height":"412"}""",
            """{"type":"resize","height":true}""",
            """{"type":"resize","height":null}""",
            """{"type":"resize","height":0}""",
            """{"type":"resize","height":-20}""",
            """{"type":"resize","height":2000000}""",
            """{"type":"resize","height":[300]}"""
        )
        for (raw in ignored) assertNull(raw, AidenVisualBridgeMessage.parse(raw))
    }

    @Test
    fun inlineHeightStaysWithinTheDesktopsBounds() {
        assertEquals(64f, AidenInlineVisualHeight.clamp(10f))
        assertEquals(301f, AidenInlineVisualHeight.clamp(300.2f))
        assertEquals(1_600f, AidenInlineVisualHeight.clamp(20_000f))
        assertNull(AidenInlineVisualHeight.clamp(Float.NaN))
    }

    @Test
    fun aRowGoesLiveOnlyOnceThePageHasDrawnAndReportedItsHeight() {
        var state = AidenInlineVisualState().loading().documentLoaded()
        assertEquals(AidenInlineVisualState.Phase.RENDERING, state.phase)
        state = state.receive(AidenVisualBridgeMessage.Resize(2_400f))
        assertFalse("A height alone keeps the snapshot until the page has drawn.", state.isLive)
        state = state.receive(AidenVisualBridgeMessage.Ready)
        assertTrue(state.isLive)
        assertEquals(1_600f, state.height)
        state = state.receive(AidenVisualBridgeMessage.Resize(320f))
        assertEquals("A live page keeps resizing its row.", 320f, state.height)

        // Letting the page go keeps its height, so the snapshot holds the row's size.
        state = state.released()
        assertEquals(AidenInlineVisualState.Phase.IDLE, state.phase)
        assertTrue(state.hasBeenLive)
        assertEquals(320f, state.height)
    }

    @Test
    fun aPageFromAnOlderMacThatReportsNoHeightKeepsTheSnapshot() {
        val state = AidenInlineVisualState().loading().documentLoaded().receive(AidenVisualBridgeMessage.Ready)
        assertEquals(AidenInlineVisualState.Phase.UNAVAILABLE, state.phase)
        // Unavailable is final for the row: a later slot doesn't try again.
        assertEquals(AidenInlineVisualState.Phase.UNAVAILABLE, state.released().loading().phase)
    }

    @Test
    fun aQuietPageIsShownIfItReportedAHeightAndGivenUpOtherwise() {
        val sized = AidenInlineVisualState().loading().documentLoaded()
            .receive(AidenVisualBridgeMessage.Resize(200f))
            .renderTimedOut()
        assertTrue(sized.isLive)
        val silent = AidenInlineVisualState().loading().documentLoaded().renderTimedOut()
        assertEquals(AidenInlineVisualState.Phase.UNAVAILABLE, silent.phase)
        assertFalse(AidenInlineVisualState().loading().failed().isAvailable)
    }

    @Test
    fun onlyAHeightFromTheCurrentPageCounts() {
        val state = AidenInlineVisualState()
            .receive(AidenVisualBridgeMessage.Resize(500f))
            .loading()
            .receive(AidenVisualBridgeMessage.Resize(500f))
        assertNull(state.height)
        assertEquals(
            AidenInlineVisualState.Phase.UNAVAILABLE,
            state.documentLoaded().receive(AidenVisualBridgeMessage.Ready).phase
        )
    }

    @Test
    fun atMostTwoRowsHoldALiveVisual() {
        var budget = AidenLiveVisualBudget()
            .visibility("a", true)
            .visibility("b", true)
            .visibility("c", true)
        assertTrue(budget.holdsSlot("a"))
        assertTrue(budget.holdsSlot("b"))
        assertFalse("Two on-screen holders keep their slots; the third waits.", budget.holdsSlot("c"))
        assertEquals(listOf("c"), budget.waiting)

        // A holder scrolling away hands its slot to the row waiting on screen.
        budget = budget.visibility("a", false)
        assertFalse(budget.holdsSlot("a"))
        assertTrue(budget.holdsSlot("c"))
        assertEquals(2, budget.holders.size)
    }

    @Test
    fun anOffScreenHolderKeepsItsPageUntilAVisibleRowNeedsTheSlot() {
        var budget = AidenLiveVisualBudget()
            .visibility("a", true)
            .visibility("b", true)
            .visibility("a", false)
        assertTrue("Nothing waits, so scrolling back redraws nothing.", budget.holdsSlot("a"))
        budget = budget.visibility("a", true)
        assertTrue(budget.holdsSlot("a"))

        // The least recently seen off-screen holder gives way first.
        budget = budget.visibility("b", false).visibility("a", false).visibility("c", true)
        assertFalse(budget.holdsSlot("b"))
        assertTrue(budget.holdsSlot("a"))
        assertTrue(budget.holdsSlot("c"))
    }

    @Test
    fun aRowLeavingTheListFreesItsSlotForAWaitingRow() {
        var budget = AidenLiveVisualBudget(capacity = 1).visibility("a", true).visibility("b", true)
        assertFalse(budget.holdsSlot("b"))
        budget = budget.removed("a")
        assertTrue(budget.holdsSlot("b"))
        budget = budget.removed("b")
        assertTrue(budget.holders.isEmpty())
        assertTrue(budget.waiting.isEmpty())
        // A removed row that comes back on screen asks again.
        assertTrue(budget.visibility("a", true).holdsSlot("a"))
    }

    @Test
    fun slotsRememberTheLastFewPagesPerAppearance() {
        val slots = AidenLiveVisualSlots(capacity = 2, maximumDocuments = 2)
        slots.remember("<p>a</p>", "a", "light", "aiden")
        assertNull(slots.document("a", "dark", "aiden"))
        slots.remember("<p>b</p>", "b", "light", "aiden")
        assertEquals("<p>a</p>", slots.document("a", "light", "aiden"))
        slots.remember("<p>c</p>", "c", "light", "aiden")
        assertNull("The least recently used page goes first.", slots.document("b", "light", "aiden"))
        assertEquals("<p>a</p>", slots.document("a", "light", "aiden"))
    }
}
