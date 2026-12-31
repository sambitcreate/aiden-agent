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
        assertTrue(state.reportsNoHeight)
        // Unavailable is final for this state, which the screen's slots keep
        // while the list disposes and recomposes the row: a later slot doesn't try again.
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
    fun aRowComposedAgainKeepsItsLiveHeightAndAFailedRowStaysOnItsSnapshot() {
        val slots = AidenLiveVisualSlots(hostKey = { "mac" }, hostMemory = AidenLiveVisualHostMemory())
        slots.updateState("a") {
            it.loading().documentLoaded()
                .receive(AidenVisualBridgeMessage.Resize(420f))
                .receive(AidenVisualBridgeMessage.Ready)
        }
        slots.updateState("b") { it.loading().failed() }
        // The list disposes the rows and composes them again: they read their
        // state back from the screen's slots.
        assertTrue(slots.state("a").isLive)
        assertEquals(420f, slots.state("a").height)
        assertFalse(slots.state("b").isAvailable)
        assertEquals(AidenInlineVisualState(), slots.state("c"))
    }

    @Test
    fun oneHeightlessPageFromTheMacMakesEveryRowOnThatBuildSkipTheLiveView() {
        val memory = AidenLiveVisualHostMemory()
        var build = "mac\u001f0.72.0"
        val chat = AidenLiveVisualSlots(hostKey = { build }, hostMemory = memory)
        // A page from the offline cache may predate the Mac's update: it gives up its own row only.
        chat.updateState("cached", fromFreshDocument = false) {
            it.loading().documentLoaded().receive(AidenVisualBridgeMessage.Ready)
        }
        assertFalse(chat.state("cached").isAvailable)
        assertTrue(chat.state("b").isAvailable)

        chat.updateState("a", fromFreshDocument = true) {
            it.loading().documentLoaded().receive(AidenVisualBridgeMessage.Ready)
        }
        assertFalse("Another visual on the same Mac doesn't fetch its page.", chat.state("b").isAvailable)
        val otherChat = AidenLiveVisualSlots(hostKey = { build }, hostMemory = memory)
        assertFalse("Nor does a visual in another chat on that Mac.", otherChat.state("z").isAvailable)
        build = "mac\u001f0.74.0"
        assertTrue("The updated Mac is tried again.", chat.state("b").isAvailable)
    }

    @Test
    fun anInlinePageCanPromptOnlyRightAfterATouch() {
        var now = 10_000L
        val frames = ManualFrames()
        val delivered = mutableListOf<AidenVisualBridgeMessage>()
        val relay = AidenVisualMessageRelay(inline = true, clock = { now }, frames = frames) { delivered += it }
        // A row scrolled into view: the page asks as it loads.
        relay.receive(AidenVisualBridgeMessage.Prompt("Sent by itself"))
        relay.receive(AidenVisualBridgeMessage.OpenUrl("https://example.com/"))
        assertTrue(delivered.isEmpty())

        relay.touched()
        now += 900
        relay.receive(AidenVisualBridgeMessage.Prompt("After a tap"))
        assertEquals(listOf<AidenVisualBridgeMessage>(AidenVisualBridgeMessage.Prompt("After a tap")), delivered)
        now += 300
        relay.receive(AidenVisualBridgeMessage.OpenUrl("https://example.com/"))
        assertEquals("A second after the touch, the page can't ask again.", 1, delivered.size)

        // Full screen keeps its own confirmations and the page's cooldown.
        val fullScreen = mutableListOf<AidenVisualBridgeMessage>()
        AidenVisualMessageRelay(inline = false, clock = { now }, frames = ManualFrames()) { fullScreen += it }
            .receive(AidenVisualBridgeMessage.Prompt("Full screen"))
        assertEquals(1, fullScreen.size)
    }

    @Test
    fun heightsArriveAtMostOncePerFrameAndReadyFollowsTheLastOne() {
        val frames = ManualFrames()
        val delivered = mutableListOf<AidenVisualBridgeMessage>()
        val relay = AidenVisualMessageRelay(inline = true, clock = { 0L }, frames = frames) { delivered += it }
        for (height in 100..400 step 10) relay.receive(AidenVisualBridgeMessage.Resize(height.toFloat()))
        assertTrue(delivered.isEmpty())
        frames.run()
        assertEquals(listOf<AidenVisualBridgeMessage>(AidenVisualBridgeMessage.Resize(400f)), delivered)

        relay.receive(AidenVisualBridgeMessage.Resize(400.6f))
        frames.run()
        assertEquals("Less than a point is no change.", 1, delivered.size)

        relay.receive(AidenVisualBridgeMessage.Resize(480f))
        relay.receive(AidenVisualBridgeMessage.Ready)
        assertEquals(
            listOf(AidenVisualBridgeMessage.Resize(480f), AidenVisualBridgeMessage.Ready),
            delivered.drop(1)
        )
        frames.run()
        relay.close()
        relay.receive(AidenVisualBridgeMessage.Resize(900f))
        frames.run()
        assertEquals("Nothing arrives once the view is gone.", 3, delivered.size)
    }

    private class ManualFrames : AidenFrameScheduler {
        private var pending: (() -> Unit)? = null

        override fun post(callback: () -> Unit) {
            pending = callback
        }

        override fun cancel() {
            pending = null
        }

        fun run() {
            val callback = pending ?: return
            pending = null
            callback()
        }
    }

    @Test
    fun slotsRememberTheLastFewPagesPerAppearance() {
        val slots = AidenLiveVisualSlots(
            hostKey = { "mac" },
            hostMemory = AidenLiveVisualHostMemory(),
            capacity = 2,
            maximumDocuments = 2
        )
        fun page(html: String) = AidenLiveVisualSlots.Document(html, isFresh = true)
        slots.remember(page("<p>a</p>"), "a", "light", "aiden")
        assertNull(slots.document("a", "dark", "aiden"))
        slots.remember(page("<p>b</p>"), "b", "light", "aiden")
        assertEquals(page("<p>a</p>"), slots.document("a", "light", "aiden"))
        slots.remember(page("<p>c</p>"), "c", "light", "aiden")
        assertNull("The least recently used page goes first.", slots.document("b", "light", "aiden"))
        assertEquals(page("<p>a</p>"), slots.document("a", "light", "aiden"))
    }
}
