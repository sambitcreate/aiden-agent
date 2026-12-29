package sbtbiswas.AidenOnTheGo

import java.io.IOException
import java.time.Instant
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.remote.AidenHtmlPreviewCodeFont
import sbtbiswas.AidenOnTheGo.features.remote.AidenHtmlPreviewTheme
import sbtbiswas.AidenOnTheGo.features.remote.AidenHtmlPreviewUiFont
import sbtbiswas.AidenOnTheGo.features.remote.AidenLinkOfferGate
import sbtbiswas.AidenOnTheGo.features.remote.AidenPreviewNavigation
import sbtbiswas.AidenOnTheGo.features.remote.AidenSandboxedHtmlDocument
import sbtbiswas.AidenOnTheGo.features.remote.AidenWebContentRecovery
import sbtbiswas.AidenOnTheGo.features.remote.AidenPreviewNetworkBlock
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeController
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeTransport
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceArtifactDocumentLoad
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceArtifactsPhase
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceArtifactsRoute
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceArtifactsTransport
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceArtifactsViewModel
import sbtbiswas.AidenOnTheGo.models.AidenKeepAwakeStatus
import sbtbiswas.AidenOnTheGo.models.AidenServerHost
import sbtbiswas.AidenOnTheGo.models.AidenVisualDocumentScheme
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceArtifactList
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceArtifactSummary
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotCache
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorEnvelope

class AidenRev71ArtifactsAndKeepAwakeTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    // ---------- Fixtures ----------

    private class FakeArtifactsComputer(
        var list: AidenWorkspaceArtifactList = AidenWorkspaceArtifactList(emptyList())
    ) : AidenWorkspaceArtifactsTransport {
        var listFailure: Throwable? = null
        var documentFailure: Throwable? = null
        var documents = mutableMapOf<String, String>()
        val requests = mutableListOf<Triple<String, AidenVisualDocumentScheme, String>>()
        var listGate: CompletableDeferred<Unit>? = null
        var onListStart: CompletableDeferred<Unit>? = null

        override suspend fun workspaceArtifacts(workspaceId: String): AidenWorkspaceArtifactList {
            onListStart?.complete(Unit)
            listGate?.await()
            listFailure?.let { throw it }
            return list
        }

        override suspend fun workspaceArtifactDocument(
            workspaceId: String,
            artifactId: String,
            scheme: AidenVisualDocumentScheme,
            theme: String
        ): String {
            requests += Triple(artifactId, scheme, theme)
            documentFailure?.let { throw it }
            return documents[artifactId] ?: "<h1>$artifactId</h1>"
        }
    }

    private class FakeKeepAwakeComputer(
        revision: String = "r1",
        supported: Boolean = true,
        enabled: Boolean = false
    ) : AidenKeepAwakeTransport {
        var stored = AidenKeepAwakeStatus(
            revision = revision,
            supported = supported,
            enabled = enabled,
            active = if (supported) enabled else null
        )
            private set
        var readFailure: Throwable? = null
        var writeFailure: Throwable? = null
        var dropsAnswer = false
        var readGate: CompletableDeferred<Unit>? = null
        var writeGate: CompletableDeferred<Unit>? = null
        var onReadStart: CompletableDeferred<Unit>? = null
        var onWriteStart: CompletableDeferred<Unit>? = null
        val writes = mutableListOf<Pair<String, Boolean>>()
        var reads = 0
            private set

        override suspend fun keepAwake(): AidenKeepAwakeStatus {
            reads += 1
            onReadStart?.complete(Unit)
            readGate?.await()
            readFailure?.let { throw it }
            return stored
        }

        override suspend fun updateKeepAwake(revision: String, enabled: Boolean): AidenKeepAwakeStatus {
            writes += revision to enabled
            onWriteStart?.complete(Unit)
            writeGate?.await()
            writeFailure?.let { throw it }
            stored = AidenKeepAwakeStatus(
                revision = "r${writes.size + 1}",
                supported = true,
                enabled = enabled,
                active = enabled
            )
            if (dropsAnswer) throw IOException("answer lost")
            return stored
        }

        fun changeOnComputer(enabled: Boolean) {
            stored = stored.copy(
                revision = "${stored.revision}-local",
                enabled = enabled,
                active = enabled
            )
        }
    }

    private fun artifact(
        id: String,
        title: String,
        updatedAt: String = "2026-11-28T09:00:00.000Z"
    ) = AidenWorkspaceArtifactSummary(
        id = id,
        title = title,
        kind = AidenWorkspaceArtifactSummary.PAGE,
        updatedAt = Instant.parse(updatedAt)
    )

    private fun serverError(
        status: Int,
        code: AidenRemoteErrorCode = AidenRemoteErrorCode.INTERNAL_ERROR
    ) = AidenRemoteClientException.Server(
        status,
        AidenRemoteErrorEnvelope.Body(code, "refused", "req_test_1", false)
    )

    private val lightPalette = AidenPalette(
        canvasHex = "#F6F7F9",
        sidebarHex = "#F3F3F1",
        raisedHex = "#FFFFFF",
        foregroundHex = "#3D3F41",
        secondaryHex = "#686866",
        accentHex = "#1F2228",
        successHex = "#087C58",
        warningHex = "#9A6700",
        dangerHex = "#C3322B"
    )

    private val darkPalette = AidenPalette(
        canvasHex = "#181B21",
        sidebarHex = "#1F232B",
        raisedHex = "#252A33",
        foregroundHex = "#E7E9EE",
        secondaryHex = "#A8ADB8",
        accentHex = "#F5F5F3",
        successHex = "#55C99B",
        warningHex = "#E6B750",
        dangerHex = "#E25750",
        isDark = true
    )

    // ---------- Artifacts route & model ----------

    @Test
    fun artifactsRouteOnlyAsksANewRevisionDesktop() {
        val mac = AidenServerHost(AidenServerHost.Platform.DARWIN, AidenServerHost.Kind.DESKTOP)
        val linux = AidenServerHost(AidenServerHost.Platform.LINUX, AidenServerHost.Kind.DESKTOP)
        val server = AidenServerHost(AidenServerHost.Platform.LINUX, AidenServerHost.Kind.SERVER)

        assertEquals(AidenWorkspaceArtifactsRoute.Ask, AidenWorkspaceArtifactsViewModel.route(mac, true, true))
        assertEquals(AidenWorkspaceArtifactsRoute.Ask, AidenWorkspaceArtifactsViewModel.route(linux, true, true))
        assertEquals(AidenWorkspaceArtifactsRoute.Offline, AidenWorkspaceArtifactsViewModel.route(mac, false, true))
        assertEquals(
            AidenWorkspaceArtifactsRoute.Unavailable(AidenWorkspaceArtifactsViewModel.NEEDS_NEWER_AIDEN),
            AidenWorkspaceArtifactsViewModel.route(null, true, true)
        )
        assertEquals(
            AidenWorkspaceArtifactsRoute.Unavailable(AidenWorkspaceArtifactsViewModel.NOT_ON_THIS_COMPUTER),
            AidenWorkspaceArtifactsViewModel.route(server, true, true)
        )
        assertEquals(
            AidenWorkspaceArtifactsRoute.Unavailable(AidenWorkspaceArtifactsViewModel.NO_ACCESS),
            AidenWorkspaceArtifactsViewModel.route(mac, true, false)
        )
    }

    @Test
    fun artifactsListShowsNewestFirstAndReportsTruncation() = runTest {
        val computer = FakeArtifactsComputer(
            AidenWorkspaceArtifactList(
                artifacts = listOf(
                    artifact("artifact_old", "Old notes", "2026-11-20T09:00:00.000Z"),
                    artifact("artifact_new", "Release checklist", "2026-11-28T09:00:00.000Z")
                ),
                truncated = true
            )
        )
        val model = AidenWorkspaceArtifactsViewModel("workspace_app")
        assertEquals(AidenWorkspaceArtifactsPhase.Loading, model.current.phase)

        model.load(AidenWorkspaceArtifactsRoute.Ask, computer)

        assertEquals(AidenWorkspaceArtifactsPhase.Loaded, model.current.phase)
        assertEquals(listOf("Release checklist", "Old notes"), model.current.artifacts.map { it.title })
        assertTrue(model.current.truncated)
    }

    @Test
    fun artifactsMissingRouteSaysTheComputerKeepsNoPages() = runTest {
        val computer = FakeArtifactsComputer().apply {
            listFailure = serverError(404, AidenRemoteErrorCode.NOT_FOUND)
        }
        val model = AidenWorkspaceArtifactsViewModel("workspace_app")

        model.load(AidenWorkspaceArtifactsRoute.Ask, computer)

        assertEquals(
            AidenWorkspaceArtifactsPhase.Unavailable(AidenWorkspaceArtifactsViewModel.NOT_ON_THIS_COMPUTER),
            model.current.phase
        )
        assertTrue(model.current.artifacts.isEmpty())
    }

    @Test
    fun artifactsFirstReadFailuresSayWhy() = runTest {
        val computer = FakeArtifactsComputer()
        val model = AidenWorkspaceArtifactsViewModel("workspace_app")

        computer.listFailure = IOException("no route")
        model.load(AidenWorkspaceArtifactsRoute.Ask, computer)
        assertEquals(
            AidenWorkspaceArtifactsPhase.Failed(AidenWorkspaceArtifactsViewModel.OFFLINE),
            model.current.phase
        )

        computer.listFailure = AidenRemoteClientException.InvalidResponse()
        model.load(AidenWorkspaceArtifactsRoute.Ask, computer)
        assertEquals(
            AidenWorkspaceArtifactsPhase.Failed(AidenWorkspaceArtifactsViewModel.COULD_NOT_LOAD),
            model.current.phase
        )
    }

    @Test
    fun artifactsReconnectLoadsBehindSkeletonsNotTheOldFailure() = runTest {
        val computer = FakeArtifactsComputer(
            AidenWorkspaceArtifactList(
                listOf(artifact("artifact_a", "A"), artifact("artifact_b", "B"))
            )
        )
        val model = AidenWorkspaceArtifactsViewModel("workspace_app")
        model.load(AidenWorkspaceArtifactsRoute.Offline, null)
        assertEquals(
            AidenWorkspaceArtifactsPhase.Failed(AidenWorkspaceArtifactsViewModel.OFFLINE),
            model.current.phase
        )

        val started = CompletableDeferred<Unit>()
        val gate = CompletableDeferred<Unit>()
        computer.onListStart = started
        computer.listGate = gate
        val reconnect = launch { model.load(AidenWorkspaceArtifactsRoute.Ask, computer) }
        started.await()
        assertEquals(AidenWorkspaceArtifactsPhase.Loading, model.current.phase)

        gate.complete(Unit)
        reconnect.join()
        assertEquals(AidenWorkspaceArtifactsPhase.Loaded, model.current.phase)
        assertEquals(2, model.current.artifacts.size)
    }

    @Test
    fun artifactsFailedRefreshKeepsTheListOnScreen() = runTest {
        val computer = FakeArtifactsComputer(
            AidenWorkspaceArtifactList(
                listOf(artifact("artifact_a", "A"), artifact("artifact_b", "B"))
            )
        )
        val model = AidenWorkspaceArtifactsViewModel("workspace_app")
        model.load(AidenWorkspaceArtifactsRoute.Ask, computer)

        computer.listFailure = IOException("timed out")
        model.load(AidenWorkspaceArtifactsRoute.Ask, computer)
        assertEquals(AidenWorkspaceArtifactsPhase.Loaded, model.current.phase)
        assertEquals(2, model.current.artifacts.size)
        assertEquals(AidenWorkspaceArtifactsViewModel.OFFLINE, model.current.refreshFailure)

        computer.listFailure = null
        model.load(AidenWorkspaceArtifactsRoute.Ask, computer)
        assertNull(model.current.refreshFailure)

        model.load(AidenWorkspaceArtifactsRoute.Offline, null)
        assertEquals(2, model.current.artifacts.size)
        assertEquals(AidenWorkspaceArtifactsViewModel.OFFLINE, model.current.refreshFailure)
    }

    @Test
    fun artifactsOlderReadCannotReplaceANewerOne() = runTest {
        val older = FakeArtifactsComputer(
            AidenWorkspaceArtifactList(listOf(artifact("artifact_old", "Old page")))
        )
        val started = CompletableDeferred<Unit>()
        val gate = CompletableDeferred<Unit>()
        older.onListStart = started
        older.listGate = gate
        val model = AidenWorkspaceArtifactsViewModel("workspace_app")
        val oldTask = launch { model.load(AidenWorkspaceArtifactsRoute.Ask, older) }
        started.await()

        val fresh = FakeArtifactsComputer(
            AidenWorkspaceArtifactList(listOf(artifact("artifact_fresh", "Fresh page", "2026-11-29T09:00:00.000Z")))
        )
        model.load(AidenWorkspaceArtifactsRoute.Ask, fresh)
        gate.complete(Unit)
        oldTask.join()

        assertEquals(listOf("Fresh page"), model.current.artifacts.map { it.title })
    }

    @Test
    fun artifactsDocumentLoadsForThePhonesLookAndCaches() = runTest {
        val page = artifact("artifact_new", "Release checklist")
        val computer = FakeArtifactsComputer(
            AidenWorkspaceArtifactList(listOf(page))
        ).apply {
            documents[page.id] = "<h1>Checklist</h1>"
        }
        val model = AidenWorkspaceArtifactsViewModel("workspace_app")
        model.load(AidenWorkspaceArtifactsRoute.Ask, computer)

        val live = model.document(page, AidenVisualDocumentScheme.DARK, "aiden", computer)
        assertTrue(live is AidenWorkspaceArtifactDocumentLoad.Live)
        assertEquals("<h1>Checklist</h1>", (live as AidenWorkspaceArtifactDocumentLoad.Live).html)
        assertEquals(AidenVisualDocumentScheme.DARK, computer.requests.single().second)
        assertEquals("aiden", computer.requests.single().third)

        computer.documentFailure = IOException("connection lost")
        val again = model.document(page, AidenVisualDocumentScheme.DARK, "aiden", computer)
        val otherLook = model.document(page, AidenVisualDocumentScheme.LIGHT, "aiden", computer)
        val offline = model.document(page, AidenVisualDocumentScheme.DARK, "aiden", null)

        assertTrue(again is AidenWorkspaceArtifactDocumentLoad.Cached)
        assertTrue(otherLook is AidenWorkspaceArtifactDocumentLoad.Failed)
        assertTrue(offline is AidenWorkspaceArtifactDocumentLoad.Cached)
    }

    @Test
    fun artifactsRemovedDocumentFailsInsteadOfShowingAnOldCopy() = runTest {
        val page = artifact("artifact_new", "Release checklist")
        val computer = FakeArtifactsComputer().apply { documents[page.id] = "<h1>Checklist</h1>" }
        val model = AidenWorkspaceArtifactsViewModel("workspace_app")
        model.load(AidenWorkspaceArtifactsRoute.Ask, computer)
        model.document(page, AidenVisualDocumentScheme.LIGHT, "aiden", computer)

        computer.documentFailure = serverError(404, AidenRemoteErrorCode.NOT_FOUND)
        val load = model.document(page, AidenVisualDocumentScheme.LIGHT, "aiden", computer)

        assertTrue(load is AidenWorkspaceArtifactDocumentLoad.Failed)
        val message = (load as AidenWorkspaceArtifactDocumentLoad.Failed).message
        assertEquals(AidenWorkspaceArtifactsViewModel.DOCUMENT_MISSING, message)
        assertTrue(message != AidenWorkspaceArtifactsViewModel.documentFailureMessage(IOException("timed out")))
    }

    @Test
    fun artifactsDocumentFailureMessagesAreDistinct() {
        assertEquals(
            AidenWorkspaceArtifactsViewModel.DOCUMENT_UNREACHABLE,
            AidenWorkspaceArtifactsViewModel.documentFailureMessage(IOException("offline"))
        )
        assertEquals(
            AidenWorkspaceArtifactsViewModel.DOCUMENT_MISSING,
            AidenWorkspaceArtifactsViewModel.documentFailureMessage(serverError(404, AidenRemoteErrorCode.NOT_FOUND))
        )
        assertEquals(
            AidenWorkspaceArtifactsViewModel.DOCUMENT_UNAVAILABLE,
            AidenWorkspaceArtifactsViewModel.documentFailureMessage(AidenRemoteClientException.MissingCredential)
        )
        assertEquals(
            AidenWorkspaceArtifactsViewModel.DOCUMENT_FAILED,
            AidenWorkspaceArtifactsViewModel.documentFailureMessage(serverError(500))
        )
    }

    // ---------- HTML preview theme ----------

    @Test
    fun htmlPreviewThemeCarriesPaletteVariablesAsZeroSpecificityRules() {
        val css = AidenHtmlPreviewTheme.css(
            palette = lightPalette,
            scheme = AidenVisualDocumentScheme.LIGHT,
            uiFont = AidenHtmlPreviewUiFont.SYSTEM,
            codeFont = AidenHtmlPreviewCodeFont.SF_MONO,
            bodySize = 16f
        )
        assertTrue(css.contains("--surface-background:#F6F7F9"))
        assertTrue(css.contains("--surface-popover:#FFFFFF"))
        assertTrue(css.contains("--text-primary:#3D3F41"))
        assertTrue(css.contains("--text-secondary:#686866"))
        assertTrue(css.contains("--border-separator:rgb(61 63 65 / 0.087)"))
        assertTrue(css.contains("--accent:#1F2228"))
        assertTrue(css.contains("--fill-accent:#1F2228"))
        assertTrue(css.contains("--fill-accent-foreground:#FFFFFF"))
        assertTrue(css.contains("--font-ui-family:-apple-system,system-ui,sans-serif"))
        assertTrue(css.contains("--font-code-family:ui-monospace,\"SF Mono\",Menlo,monospace"))
        assertTrue(css.contains("--ui-font-size:16.0px"))
        assertTrue(css.contains("color-scheme:light"))
        assertTrue(css.contains("font-size:16.0px"))

        val selectors = selectors(css)
        assertTrue(selectors.size >= 4)
        for (selector in selectors) {
            assertTrue("unwrapped selector: $selector", selector.startsWith(":where(") && selector.endsWith(")"))
        }
    }

    @Test
    fun htmlPreviewThemeSupportsDarkSchemeAndFontVariants() {
        val dark = AidenHtmlPreviewTheme.css(
            palette = darkPalette,
            scheme = AidenVisualDocumentScheme.DARK,
            uiFont = AidenHtmlPreviewUiFont.ROUNDED,
            codeFont = AidenHtmlPreviewCodeFont.MENLO,
            bodySize = 19f
        )
        assertTrue(dark.contains("color-scheme:dark"))
        assertFalse(dark.contains("color-scheme:light"))
        assertTrue(dark.contains("--surface-background:#181B21"))
        assertTrue(dark.contains("--font-ui-family:ui-rounded"))
        assertTrue(dark.contains("--font-code-family:Menlo"))
        assertTrue(dark.contains("font-size:19.0px"))

        val humanist = AidenHtmlPreviewTheme.css(
            palette = lightPalette,
            scheme = AidenVisualDocumentScheme.LIGHT,
            uiFont = AidenHtmlPreviewUiFont.HUMANIST,
            codeFont = AidenHtmlPreviewCodeFont.MONACO,
            bodySize = 16f
        )
        assertTrue(humanist.contains("--font-ui-family:\"Avenir Next\""))
        assertTrue(humanist.contains("--font-code-family:Monaco"))

        val darkBoolean = AidenHtmlPreviewTheme.css(
            palette = darkPalette,
            dark = true,
            bodySize = 16f
        )
        assertTrue(darkBoolean.contains("color-scheme:dark"))
    }

    private fun selectors(css: String): List<String> {
        val result = mutableListOf<String>()
        for (chunk in css.split("{").dropLast(1)) {
            val prelude = chunk.substringAfterLast("}")
            var depth = 0
            var current = StringBuilder()
            for (character in prelude) {
                when (character) {
                    '(' -> {
                        depth += 1
                        current.append(character)
                    }
                    ')' -> {
                        depth -= 1
                        current.append(character)
                    }
                    ',' -> if (depth == 0) {
                        result += current.toString().trim()
                        current = StringBuilder()
                    } else {
                        current.append(character)
                    }
                    else -> current.append(character)
                }
            }
            result += current.toString().trim()
        }
        return result
    }

    // ---------- Sandboxed HTML document & navigation ----------

    @Test
    fun sandboxedHtmlDocumentInjectsCspThemeViewportAndWebRtcRemoval() {
        val page = "<!doctype html><html><head><title>Test</title><script>window.pageScriptRan = 1</script></head><body><p>Hi</p></body></html>"
        val css = ":where(body){margin:0;padding:16px}"
        val prepared = AidenSandboxedHtmlDocument.prepare(page, css, allowsScripts = true)
        val csp = "default-src 'none'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; script-src 'unsafe-inline'"

        assertTrue(prepared.contains("http-equiv=\"Content-Security-Policy\" content=\"$csp\""))
        assertTrue(prepared.contains("<style id=\"aiden-preview-theme\">$css</style>"))
        assertTrue(prepared.contains("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">"))
        assertTrue(prepared.contains("aiden-preview-no-webrtc"))
        assertTrue(prepared.contains("delete window[name]"))
        assertTrue(prepared.indexOf("Content-Security-Policy") < prepared.indexOf("<title>"))
        assertTrue(prepared.indexOf("aiden-preview-theme") < prepared.indexOf("<title>"))
        assertTrue(prepared.indexOf("aiden-preview-no-webrtc") < prepared.indexOf("window.pageScriptRan"))
    }

    @Test
    fun sandboxedHtmlDocumentDisablesScriptsForStaticPreviews() {
        val page = "<!doctype html><html><head><meta name=\"viewport\" content=\"width=device-width\"></head><body><p>Hi</p></body></html>"
        val prepared = AidenSandboxedHtmlDocument.prepare(page, themeCSS = null, allowsScripts = false)

        assertTrue(
            prepared.contains(
                "default-src 'none'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; script-src 'none'"
            )
        )
        assertFalse(prepared.contains("aiden-preview-no-webrtc"))
        assertFalse(prepared.contains("aiden-preview-theme"))
        assertEquals(1, Regex("(?i)name\\s*=\\s*[\"']?viewport").findAll(prepared).count())
    }

    @Test
    fun sandboxedHtmlDocumentHandlesFragmentsAndDoctypes() {
        val fragment = AidenSandboxedHtmlDocument.prepare("<p>hi</p>", null, allowsScripts = false)
        assertTrue(fragment.startsWith("<head><meta http-equiv=\"Content-Security-Policy\""))
        assertTrue(fragment.endsWith("</head><p>hi</p>"))

        val doctype = AidenSandboxedHtmlDocument.prepare("<!doctype html><p>hi</p>", null, allowsScripts = false)
        assertTrue(doctype.startsWith("<!doctype html><head>"))
        assertTrue(doctype.contains("</head><p>hi</p>"))

        val noHead = AidenSandboxedHtmlDocument.prepare("<html><body><p>hi</p></body></html>", null, allowsScripts = false)
        assertTrue(noHead.contains("<html><head><meta http-equiv=\"Content-Security-Policy\""))
        assertTrue(noHead.contains("</head><body><p>hi</p></body></html>"))
    }

    @Test
    fun sandboxedHtmlDocumentUsesOnlyExpectedCspForScripts() {
        val withScripts = AidenSandboxedHtmlDocument.csp(true)
        val withoutScripts = AidenSandboxedHtmlDocument.csp(false)
        assertTrue(withScripts.endsWith("script-src 'unsafe-inline'"))
        assertTrue(withoutScripts.endsWith("script-src 'none'"))
        assertTrue(withScripts.startsWith("default-src 'none'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:;"))
    }

    @Test
    fun previewNavigationAllowsOnlyItsOwnDocumentAndOffersTappedHttpsLinks() {
        fun decide(
            raw: String?,
            mainFrame: Boolean? = true,
            tap: Boolean = false,
            loaded: Boolean = true
        ) = AidenPreviewNavigation.decision(raw, mainFrame, tap, loaded)

        assertEquals(AidenPreviewNavigation.Decision.Allow, decide("about:blank", loaded = false))
        assertEquals(AidenPreviewNavigation.Decision.Cancel, decide("about:blank"))
        assertEquals(AidenPreviewNavigation.Decision.Cancel, decide("https://example.com"))
        assertEquals(AidenPreviewNavigation.Decision.Cancel, decide("https://example.com", loaded = false))

        val link = AidenPreviewNavigation.Decision.OfferLink("https://example.com/a")
        assertEquals(link, decide("https://example.com/a", tap = true))
        for (refused in listOf(
            "https://u:p@example.com",
            "javascript:alert(1)",
            "file:///etc/hosts",
            "http://example.com"
        )) {
            assertEquals(refused, AidenPreviewNavigation.Decision.Cancel, decide(refused, tap = true))
        }
        assertEquals(AidenPreviewNavigation.Decision.Cancel, decide("https://example.com/a", mainFrame = null, tap = false))
        assertEquals(AidenPreviewNavigation.Decision.Cancel, decide("about:blank", mainFrame = null, tap = false))
        assertEquals(link, decide("https://example.com/a", mainFrame = null, tap = true))

        assertEquals(AidenPreviewNavigation.Decision.Anchor("notes"), decide("about:blank%23notes", tap = true))
        assertEquals(AidenPreviewNavigation.Decision.Anchor("notes"), decide("about:blank#notes", tap = true))
        assertEquals(AidenPreviewNavigation.Decision.Allow, decide("about:srcdoc", mainFrame = false, loaded = false))
        assertEquals(AidenPreviewNavigation.Decision.Allow, decide("about:blank", mainFrame = false, loaded = false))
        assertEquals(AidenPreviewNavigation.Decision.Cancel, decide("https://example.com/frame", mainFrame = false, loaded = false))
        assertEquals(AidenPreviewNavigation.Decision.Cancel, decide("data:text/html,hi", mainFrame = false, loaded = false))
        assertEquals(AidenPreviewNavigation.Decision.Cancel, decide(null, loaded = false))
    }

    @Test
    fun linkOfferGateRequiresATapAndCapsTouchlessOffers() {
        val start = 1_000L
        var gate = AidenLinkOfferGate()
        assertFalse(gate.admit(start))
        gate.userInteracted(start)
        assertTrue(gate.admit(start + 400))
        assertFalse("same touch offers once", gate.admit(start + 500))
        gate.userInteracted(start + 10_000)
        assertFalse("touch too old", gate.admit(start + 11_500))
        assertFalse(gate.admit(start + 11_600))

        gate = AidenLinkOfferGate()
        gate.touchBegan(100f, 300f)
        gate.touchMoved(100f, 200f)
        gate.touchMoved(100f, 300f)
        assertFalse("drag is not a tap", gate.touchEnded(100f, 300f, start))
        assertFalse(gate.admit(start + 200))
        gate.touchBegan(100f, 300f)
        gate.touchCancelled()
        assertFalse(gate.touchEnded(100f, 300f, start))
        gate.touchBegan(100f, 300f)
        gate.touchMoved(104f, 303f)
        assertTrue(gate.touchEnded(103f, 304f, start))
        assertTrue(gate.admit(start + 200))

        gate = AidenLinkOfferGate()
        fun admit(seconds: Long) = gate.admit(start + seconds * 1_000, touchlessActivationPossible = true)
        assertTrue(admit(0))
        assertFalse("too soon", admit(1))
        assertTrue(admit(3))
        assertFalse(admit(4))
        assertTrue(admit(7))
        assertFalse("three touchless offers per document", admit(10))
        assertFalse(admit(100))
        gate.userInteracted(start + 200_000)
        assertTrue("a real tap still gets through after the cap", gate.admit(start + 200_500))
        gate.documentDidLoad()
        assertTrue("new document resets the allowance", admit(300))
    }

    @Test
    fun webContentRecoveryReloadsOnceThenFailsWithinTheWindow() {
        val recovery = AidenWebContentRecovery()
        assertEquals(AidenWebContentRecovery.Action.RELOAD, recovery.processDidTerminate(10_000))
        assertEquals(AidenWebContentRecovery.Action.FAIL, recovery.processDidTerminate(12_000))
        assertEquals(AidenWebContentRecovery.Action.RELOAD, recovery.processDidTerminate(40_000))
        recovery.newDocument()
        assertEquals(AidenWebContentRecovery.Action.RELOAD, recovery.processDidTerminate(41_000))
        assertTrue(AidenPreviewNetworkBlock.isAllowedSubresourceScheme("data"))
        assertTrue(AidenPreviewNetworkBlock.isAllowedSubresourceScheme("BLOB"))
        assertFalse(AidenPreviewNetworkBlock.isAllowedSubresourceScheme("https"))
        assertFalse(AidenPreviewNetworkBlock.isAllowedSubresourceScheme("file"))
    }

    // ---------- Keep awake ----------

    @Test
    fun keepAwakeFlipShowsAtOnceAndKeepsTheComputersAnswer() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = false)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)
        assertFalse(controller.current.isOn!!)
        assertTrue(controller.current.showsRow)
        assertFalse(controller.current.isHoldingAwake)

        val started = CompletableDeferred<Unit>()
        val gate = CompletableDeferred<Unit>()
        computer.onWriteStart = started
        computer.writeGate = gate
        val save = controller.setEnabled(true, computer)
        assertNotNull(save)
        assertEquals("switch moves before the computer answers", true, controller.current.isOn)
        assertTrue(controller.current.isSaving)
        started.await()
        gate.complete(Unit)
        save!!.join()

        assertEquals("r2", controller.current.status?.revision)
        assertEquals(true, controller.current.isOn)
        assertTrue(controller.current.isHoldingAwake)
        assertNull(controller.current.errorMessage)
        assertEquals(listOf("r1" to true), computer.writes)
    }

    @Test
    fun keepAwakeFailedSaveRollsBackAndSaysSo() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = true)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)
        computer.writeFailure = IOException("timed out")

        controller.setEnabled(false, computer)?.join()

        assertEquals("computer still holds the old value", true, controller.current.isOn)
        assertEquals(AidenKeepAwakeController.COULD_NOT_SAVE, controller.current.errorMessage)
        assertTrue(controller.current.showsRow)
        assertEquals(2, computer.reads)
    }

    @Test
    fun keepAwakeRefusedSaveRollsBackWithoutAskingAgain() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = true)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)
        computer.writeFailure = serverError(500)

        controller.setEnabled(false, computer)?.join()

        assertEquals(true, controller.current.isOn)
        assertEquals(AidenKeepAwakeController.COULD_NOT_SAVE, controller.current.errorMessage)
        assertEquals(1, computer.reads)
    }

    @Test
    fun keepAwakeConflictThatCantBeReadSaysToLookAgain() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = false)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)
        computer.writeFailure = serverError(409, AidenRemoteErrorCode.REVISION_CONFLICT)
        computer.readFailure = IOException("offline")

        controller.setEnabled(true, computer)?.join()

        assertEquals(false, controller.current.isOn)
        assertEquals(AidenKeepAwakeController.CHANGED_ELSEWHERE_UNREAD, controller.current.errorMessage)
        assertTrue(controller.current.showsRow)
    }

    @Test
    fun keepAwakeChangeOnComputerWinsOverTheFlip() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = false)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)
        computer.changeOnComputer(true)
        computer.writeFailure = serverError(409, AidenRemoteErrorCode.REVISION_CONFLICT)

        controller.setEnabled(true, computer)?.join()
        assertEquals(true, controller.current.isOn)
        assertEquals("r1-local", controller.current.status?.revision)
        assertEquals(AidenKeepAwakeController.CHANGED_ELSEWHERE, controller.current.errorMessage)

        computer.writeFailure = null
        controller.setEnabled(false, computer)?.join()
        assertEquals("r1-local", computer.writes.last().first)
        assertEquals(false, controller.current.isOn)
    }

    @Test
    fun keepAwakeLostAnswerShowsWhatTheComputerSaved() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = false)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)
        computer.dropsAnswer = true

        controller.setEnabled(true, computer)?.join()

        assertEquals(true, controller.current.isOn)
        assertEquals("r2", controller.current.status?.revision)
        assertNull(controller.current.errorMessage)
        assertEquals(2, computer.reads)
    }

    @Test
    fun keepAwakeComputerWithoutTheRouteShowsNoRow() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = false).apply {
            readFailure = serverError(404, AidenRemoteErrorCode.NOT_FOUND)
        }
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)

        assertFalse(controller.current.showsRow)
        assertNull(controller.current.isOn)
        assertNull(controller.setEnabled(true, computer))
        assertTrue(computer.writes.isEmpty())
    }

    @Test
    fun keepAwakeRouteThatDisappearsMidSaveHidesTheRow() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = false)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)
        computer.writeFailure = serverError(404, AidenRemoteErrorCode.NOT_FOUND)

        controller.setEnabled(true, computer)?.join()

        assertFalse(controller.current.showsRow)
        assertNull(controller.current.errorMessage)
    }

    @Test
    fun keepAwakeUnsupportedComputerShowsNoRow() = runTest {
        val computer = FakeKeepAwakeComputer(supported = false, enabled = false)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)

        assertFalse(controller.current.showsRow)
        assertEquals(false, controller.current.isOn)
        assertNull(controller.setEnabled(true, computer))
        assertTrue(computer.writes.isEmpty())
    }

    @Test
    fun keepAwakeOfflineComputerShowsNoRowUntilItCanBeAsked() = runTest {
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = null)
        assertFalse(controller.current.showsRow)

        val computer = FakeKeepAwakeComputer(enabled = true)
        controller.load("mac-a", transport = computer)
        assertTrue(controller.current.showsRow)
        assertEquals(true, controller.current.isOn)
    }

    @Test
    fun keepAwakeFirstReadShowsALoadingSwitch() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = true)
        val started = CompletableDeferred<Unit>()
        val gate = CompletableDeferred<Unit>()
        computer.onReadStart = started
        computer.readGate = gate
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        val load = launch { controller.load("mac-a", transport = computer) }
        started.await()

        assertTrue(controller.current.showsRow)
        assertTrue(controller.current.isLoading)
        assertNull(controller.current.isOn)
        assertNull(controller.setEnabled(false, computer))

        gate.complete(Unit)
        load.join()
        assertEquals(true, controller.current.isOn)
    }

    @Test
    fun keepAwakeAnswerForTheLastComputerIsDropped() = runTest {
        val slow = FakeKeepAwakeComputer(enabled = true)
        val started = CompletableDeferred<Unit>()
        val gate = CompletableDeferred<Unit>()
        slow.onReadStart = started
        slow.readGate = gate
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        val first = launch { controller.load("mac-a", transport = slow) }
        started.await()

        val other = FakeKeepAwakeComputer(revision = "b1", enabled = false)
        controller.load("mac-b", transport = other)
        gate.complete(Unit)
        first.join()

        assertEquals("b1", controller.current.status?.revision)
        assertEquals(false, controller.current.isOn)
    }

    @Test
    fun keepAwakeSecondFlipWhileSavingSendsNothing() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = false)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)
        val started = CompletableDeferred<Unit>()
        val gate = CompletableDeferred<Unit>()
        computer.onWriteStart = started
        computer.writeGate = gate
        val save = controller.setEnabled(true, computer)
        started.await()
        assertNull(controller.setEnabled(false, computer))
        gate.complete(Unit)
        save?.join()

        assertEquals(1, computer.writes.size)
        assertEquals(true, controller.current.isOn)
    }

    @Test
    fun keepAwakeLeavingThePageDoesNotCancelTheSave() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = false)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)
        val started = CompletableDeferred<Unit>()
        val gate = CompletableDeferred<Unit>()
        computer.onWriteStart = started
        computer.writeGate = gate

        val save = controller.setEnabled(true, computer)!!
        val page = launch { save.join() }
        started.await()
        page.cancel()
        gate.complete(Unit)
        save.join()

        assertEquals(true, controller.current.isOn)
        assertTrue(computer.stored.enabled)
    }

    @Test
    fun keepAwakeFlipWithoutAConnectionSaysToConnect() = runTest {
        val computer = FakeKeepAwakeComputer(enabled = false)
        val controller = AidenKeepAwakeController(saveScope = backgroundScope)
        controller.load("mac-a", transport = computer)

        assertNull(controller.setEnabled(true, transport = null))
        assertEquals(false, controller.current.isOn)
        assertEquals(AidenKeepAwakeController.NOT_CONNECTED, controller.current.errorMessage)
    }

    @Test
    fun keepAwakeSnapshotHydratesAndTracksToggle() = runTest {
        val cache = AidenReadSnapshotCache(tempFolder.newFolder())
        val computer = FakeKeepAwakeComputer(enabled = false)
        val first = AidenKeepAwakeController(snapshotCache = cache, saveScope = backgroundScope)
        first.load("mac-a", "phone-1", computer)
        first.setEnabled(true, computer)?.join()
        assertEquals("r2", first.current.status?.revision)

        val reopened = AidenKeepAwakeController(snapshotCache = cache, saveScope = backgroundScope)
        reopened.load("mac-a", "phone-1", null)

        assertTrue(reopened.current.showsRow)
        assertFalse(reopened.current.isLoading)
        assertEquals(true, reopened.current.isOn)
        assertEquals("r2", reopened.current.status?.revision)
    }

    @Test
    fun keepAwakeAccessChecksHostAndCapabilities() {
        val mac = AidenServerHost(AidenServerHost.Platform.DARWIN, AidenServerHost.Kind.DESKTOP)
        val server = AidenServerHost(AidenServerHost.Platform.LINUX, AidenServerHost.Kind.SERVER)
        assertTrue(AidenKeepAwakeAccess.canAsk(mac, isOnline = true, canReadSchedule = true))
        assertTrue(AidenKeepAwakeAccess.canChange(mac, true, true, true))
        assertFalse(AidenKeepAwakeAccess.canAsk(null, true, true))
        assertFalse(AidenKeepAwakeAccess.canAsk(server, true, true))
        assertFalse(AidenKeepAwakeAccess.canAsk(mac, false, true))
        assertFalse(AidenKeepAwakeAccess.canAsk(mac, true, false))
        assertFalse(AidenKeepAwakeAccess.canChange(mac, true, true, false))
    }
}
