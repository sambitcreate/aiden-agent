package sbtbiswas.AidenOnTheGo

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.remote.AidenSandboxedHtmlDocument
import sbtbiswas.AidenOnTheGo.features.remote.aidenSandboxedHtmlEffectiveAllowsScripts

class AidenSandboxedHtmlViewTest {
    @Test
    fun scriptsRequireDocumentStartScriptSupportOrFallBackToDisabled() {
        assertTrue(
            aidenSandboxedHtmlEffectiveAllowsScripts(
                allowsScripts = true,
                documentStartScriptSupported = true
            )
        )
        assertFalse(
            aidenSandboxedHtmlEffectiveAllowsScripts(
                allowsScripts = true,
                documentStartScriptSupported = false
            )
        )
        assertFalse(
            aidenSandboxedHtmlEffectiveAllowsScripts(
                allowsScripts = false,
                documentStartScriptSupported = true
            )
        )
        assertFalse(
            aidenSandboxedHtmlEffectiveAllowsScripts(
                allowsScripts = false,
                documentStartScriptSupported = false
            )
        )
    }

    @Test
    fun fallbackToScriptsOffLocksDownCspAndHardeningScriptCoversWebRtcApis() {
        val effective = aidenSandboxedHtmlEffectiveAllowsScripts(
            allowsScripts = true,
            documentStartScriptSupported = false
        )
        val prepared = AidenSandboxedHtmlDocument.prepare(
            html = "<!doctype html><html><body><iframe src=\"about:blank\"></iframe></body></html>",
            themeCSS = null,
            allowsScripts = effective
        )
        assertTrue(prepared.contains("script-src 'none'"))
        assertFalse(prepared.contains("script-src 'unsafe-inline'"))
        assertFalse(prepared.contains("aiden-preview-no-webrtc"))

        val script = AidenSandboxedHtmlDocument.WEB_RTC_REMOVAL_SCRIPT
        assertTrue(script.contains("RTCPeerConnection"))
        assertTrue(script.contains("webkitRTCPeerConnection"))
        assertTrue(script.contains("RTCDataChannel"))
        assertTrue(script.contains("WebTransport"))
    }
}
