package sbtbiswas.AidenOnTheGo.features.chat

import android.graphics.Bitmap
import android.graphics.Color
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assertHeightIsEqualTo
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.ByteArrayOutputStream
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentKind
import sbtbiswas.AidenOnTheGo.models.AidenChatVisual
import sbtbiswas.AidenOnTheGo.models.AidenMessageAttachment
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme

@RunWith(AndroidJUnit4::class)
class AidenVisualRowUiTest {
    @get:Rule
    val compose = createComposeRule()

    private val snapshotBytes: ByteArray by lazy {
        val bitmap = Bitmap.createBitmap(640, 360, Bitmap.Config.ARGB_8888)
        bitmap.eraseColor(Color.rgb(104, 91, 220))
        ByteArrayOutputStream().use { output ->
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, output)
            bitmap.recycle()
            output.toByteArray()
        }
    }

    private val snapshot by lazy {
        AidenMessageAttachment(
            id = "visual-snapshot_${"2".repeat(64)}",
            name = "Plan options.png",
            mimeType = "image/png",
            kind = AidenAttachmentKind.IMAGE,
            size = snapshotBytes.size
        )
    }

    private fun show(
        visual: AidenChatVisual,
        attachments: List<AidenMessageAttachment>,
        onOpenInteractive: ((AidenVisualViewerRequest) -> Unit)? = null
    ) {
        compose.setContent {
            AidenTheme {
                AidenVisualRow(
                    visual = visual,
                    attachments = attachments,
                    loadAttachmentImage = { if (it.id == snapshot.id) snapshotBytes else null },
                    palette = AidenTheme.palette,
                    onOpenInteractive = onOpenInteractive
                )
            }
        }
    }

    @Test
    fun snapshotIsDescribedByItsTitleWithFallbackTextBeneath() {
        show(
            AidenChatVisual(
                id = "ui_fixture_01", kind = "ui", title = "Plan options", toolCallId = "call-2",
                fallbackText = "Solo: \$12.00\nTeam: \$60.00", snapshotAttachmentId = snapshot.id
            ),
            listOf(snapshot)
        )
        compose.waitUntil(5_000) {
            runCatching { compose.onNodeWithContentDescription("Plan options").assertExists() }.isSuccess
        }
        compose.onNodeWithContentDescription("Plan options").assertIsDisplayed()
        compose.onNodeWithText("Team: \$60.00", substring = true).assertIsDisplayed()
    }

    @Test
    fun withoutASnapshotTheFallbackTextStandsAlone() {
        show(
            AidenChatVisual(
                id = "ui_fixture_01", kind = "ui", title = "Plan options",
                fallbackText = "Solo: \$12.00", snapshotAttachmentId = snapshot.id
            ),
            attachments = emptyList()
        )
        compose.onNodeWithText("Solo: \$12.00").assertIsDisplayed()
        compose.onNodeWithContentDescription("Plan options").assertDoesNotExist()
    }

    @Test
    fun withNeitherSnapshotNorFallbackTheTitleStandsAlone() {
        show(AidenChatVisual(id = "artifact_fixture_01", kind = "html", title = "Weekly total"), emptyList())
        compose.onNodeWithText("Weekly total").assertIsDisplayed()
    }

    @Test
    fun withoutASnapshotOpenInteractiveIsSpokenWithItsVisibleLabelAndOpensTheVisual() {
        val opened = mutableListOf<AidenVisualViewerRequest>()
        show(
            AidenChatVisual(id = "ui_fixture_02", kind = "ui", title = "Plan options", fallbackText = "Solo: \$12.00"),
            attachments = emptyList(),
            onOpenInteractive = { opened += it }
        )
        compose.onNodeWithText("Solo: \$12.00").assertIsDisplayed()

        // The spoken name starts with the visible label (WCAG 2.5.3) and adds the title.
        val button = compose.onNode(hasClickAction() and hasContentDescription("Open interactive", substring = true))
        button.assertIsDisplayed()
        val spoken = button.fetchSemanticsNode().config[SemanticsProperties.ContentDescription].joinToString(" ")
        assertTrue("\"$spoken\" should contain the visible label", spoken.contains("Open interactive"))
        assertTrue("\"$spoken\" should name the visual", spoken.contains("Plan options"))

        button.performClick()
        assertEquals(listOf("ui_fixture_02"), opened.map { it.visual.id })
        assertNull("A snapshot-less visual opens without one", opened.single().snapshot)
    }

    @Test
    fun longFallbackTextCollapsesWithAnExpandAffordance() {
        val lines = (1..14).joinToString("\n") { "Plan line $it" }
        show(
            AidenChatVisual(id = "ui_long", kind = "ui", title = "Long plan", fallbackText = lines),
            emptyList()
        )
        compose.onNodeWithText("Show more").assertIsDisplayed().performClick()
        compose.onNodeWithText("Show less").assertIsDisplayed()
    }

    /**
     * A live row goes from its snapshot's height to the page's without
     * dropping below either: no collapse to nothing before it grows.
     */
    @Test
    fun aRowGoingLiveGrowsFromItsSnapshotsHeightWithoutCollapsing() {
        var heldHeight by mutableStateOf<Float?>(null)
        compose.mainClock.autoAdvance = false
        compose.setContent {
            AidenTheme {
                AidenInlineVisualFrame(
                    heldHeight = heldHeight,
                    reduceMotion = false,
                    modifier = Modifier.width(320.dp).testTag("frame")
                ) {
                    Box(Modifier.fillMaxWidth().height(200.dp))
                }
            }
        }
        compose.mainClock.advanceTimeByFrame()
        compose.onNodeWithTag("frame").assertHeightIsEqualTo(200.dp)

        heldHeight = 420f
        val heights = mutableListOf<Float>()
        repeat(90) {
            compose.mainClock.advanceTimeByFrame()
            heights += compose.onNodeWithTag("frame").getUnclippedBoundsInRoot().height.value
        }
        assertTrue("Heights went below the snapshot's: $heights", heights.all { it >= 199.5f })
        assertTrue("Heights overshot the page's: $heights", heights.all { it <= 420.5f + 40f })
        compose.mainClock.advanceTimeBy(2_000)
        compose.onNodeWithTag("frame").assertHeightIsEqualTo(420.dp)
    }

    /**
     * A real inline web view: only the top page reaches the native channel
     * (the sandboxed guest frame finds no `AidenVisualBridge` it can post
     * on), and the viewer's root can't scroll, so a drag moves the chat.
     */
    @Test
    fun onlyTheTopPageReachesTheNativeChannel() {
        val received = mutableListOf<AidenVisualBridgeMessage>()
        val guest = "<script>try { AidenVisualBridge.postMessage(JSON.stringify({type: 'prompt', text: 'from guest'})); } catch (e) {}" +
            "try { AidenVisualBridge.postMessage(JSON.stringify({type: 'openUrl', url: 'https://example.com/'})); } catch (e) {}</script>"
        val html = """
            <!doctype html><html><body>
            <div id="root" style="overflow-y: auto; height: 20px"><div style="height: 400px"></div></div>
            <iframe sandbox="allow-scripts" srcdoc="${guest.replace("\"", "&quot;")}"></iframe>
            <script>
            setTimeout(function () {
              var locked = getComputedStyle(document.getElementById('root')).overflowY === 'hidden';
              AidenVisualBridge.postMessage(JSON.stringify({type: 'resize', height: locked ? 240 : 999}));
              AidenVisualBridge.postMessage(JSON.stringify({type: 'ready'}));
            }, 500);
            </script></body></html>
        """.trimIndent()
        compose.setContent {
            AidenVisualWebView(
                html = html,
                onMessage = { received += it },
                onRendererGone = {},
                inline = true,
                modifier = Modifier.size(320.dp, 240.dp)
            )
        }
        compose.waitUntil(15_000) { AidenVisualBridgeMessage.Ready in received }
        compose.waitForIdle()
        assertEquals(
            listOf(AidenVisualBridgeMessage.Resize(240f), AidenVisualBridgeMessage.Ready),
            received
        )
    }
}
