package sbtbiswas.AidenOnTheGo

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.models.AidenAppProposalDecision
import sbtbiswas.AidenOnTheGo.models.AidenAppProposalRef
import sbtbiswas.AidenOnTheGo.models.AidenAppProposalView
import sbtbiswas.AidenOnTheGo.models.AidenChatMessage

class AidenAppProposalsTest {
    private val json = Json { ignoreUnknownKeys = true }

    @Test
    fun decodesSharedAppProposalsFixtureAndDropsMalformedAdditiveRefs() {
        val text = requireNotNull(javaClass.classLoader?.getResourceAsStream("contract.json"))
            .bufferedReader().use { it.readText() }
        val proposals = Json.parseToJsonElement(text).jsonObject.getValue("appProposals").jsonObject

        val ref = json.decodeFromJsonElement<AidenAppProposalRef>(proposals.getValue("ref"))
        val view = json.decodeFromJsonElement<AidenAppProposalView>(proposals.getValue("view"))
        val settled = json.decodeFromJsonElement<AidenAppProposalView>(proposals.getValue("settledView"))
        val hostOnly = json.decodeFromJsonElement<AidenAppProposalView>(proposals.getValue("hostOnlyView"))

        assertTrue(ref.isWireSafe)
        assertTrue(view.isWireSafe)
        assertEquals(true, view.remoteSupported)
        assertTrue(settled.isWireSafe)
        assertEquals("approved", settled.status)
        assertTrue(hostOnly.isWireSafe)
        assertEquals(false, hostOnly.remoteSupported)

        val badMessageJson = """
            {"id":"m1","role":"assistant","text":"Readable answer","createdAt":"2026-10-03T00:00:00Z","appProposals":[{"version":999,"id":"bad","kind":"unknown.kind","title":"x","summary":"y","fallback":"z"}]}
        """.trimIndent()
        val message = json.decodeFromString<AidenChatMessage>(badMessageJson)
        assertEquals("Readable answer", message.text)
        assertNull(message.appProposals)

        assertFalse(AidenAppProposalDecision(decision = "approve", digest = "short").isWireSafe)
    }
}
