package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.JsonObject

internal fun AidenDemoFixtures.serverPayload(): Map<String, Any?> = AidenDemoJson.map(
    "protocolVersion" to 1,
    "instanceId" to spec.instanceId,
    "name" to spec.displayName,
    "appVersion" to AidenDemoContent.APP_VERSION,
    "capabilities" to capabilities,
    "serverCapabilities" to capabilities,
    "features" to AidenDemoContent.features,
    "connectionMode" to "both",
    "minimumClientVersion" to "1.0.0",
    "serverTime" to AidenDemoJson.ts(now),
    "host" to AidenDemoJson.map("platform" to "darwin", "kind" to "desktop")
)

internal fun AidenDemoFixtures.applyCapabilities(accepts: List<String>): Map<String, Any?> {
    for (capability in accepts) {
        if (capability !in capabilities) capabilities += capability
    }
    return AidenDemoJson.map("capabilities" to capabilities)
}

internal fun AidenDemoFixtures.workspaceBase(
    id: String,
    name: String,
    revision: Int,
    extra: Map<String, Any?> = emptyMap()
): MutableMap<String, Any?> {
    val created = AidenDemoJson.ts(at(86_400))
    val payload = AidenDemoJson.map(
        "id" to id,
        "name" to name,
        "permission" to "ask",
        "memoryEnabled" to true,
        "hasFolder" to true,
        "isManagedWorktree" to false,
        "createdAt" to created,
        "updatedAt" to created,
        "revision" to "workspace_revision_$revision"
    )
    for ((key, value) in extra) payload[key] = value
    return payload
}

internal const val WORKSPACE_DESIGN_SYSTEM = "workspace_design_system"
internal const val WORKSPACE_MOBILE_BENCHMARKS = "workspace_mobile_benchmarks"

internal fun AidenDemoFixtures.workspacesPayload(): List<Map<String, Any?>> {
    val base = mutableListOf<Map<String, Any?>>()
    base += buildWorkspace(AidenDemoIds.WORKSPACE_APP) { payload ->
        payload["name"] = "aiden-agent"
        payload["git"] = AidenDemoJson.map(
            "isRepo" to true,
            "branch" to "main",
            "uncommitted" to 2,
            "ahead" to 2,
            "behind" to 0
        )
    }
    base += buildWorkspace(WORKSPACE_DESIGN_SYSTEM) { payload ->
        payload["name"] = "design-system"
        payload["git"] = AidenDemoJson.map(
            "isRepo" to true,
            "branch" to "feat/glass-dock",
            "uncommitted" to 0,
            "ahead" to 0,
            "behind" to 0
        )
    }
    base += buildWorkspace(WORKSPACE_MOBILE_BENCHMARKS) { payload ->
        payload["name"] = "mobile-benchmarks"
        payload["git"] = AidenDemoJson.map(
            "isRepo" to true,
            "branch" to "perf/startup",
            "uncommitted" to 0,
            "ahead" to 1,
            "behind" to 0
        )
    }
    base += buildWorkspace(AidenDemoIds.WORKSPACE_NOTES) { payload ->
        payload["name"] = "Notes"
    }
    base += buildWorkspace(AidenDemoIds.WORKSPACE_NO_WORKSPACE) { payload ->
        payload["name"] = "No workspace"
        payload["noWorkspace"] = true
    }
    base += buildWorkspace(AidenDemoIds.WORKSPACE_PROTOTYPE) { payload ->
        payload["name"] = "Prototype"
    }
    base += buildWorkspace(AidenDemoIds.WORKSPACE_UPLOAD_RETRY) { payload ->
        payload["name"] = "Upload retry"
        payload["isManagedWorktree"] = true
        payload["git"] = AidenDemoJson.map(
            "isRepo" to true,
            "branch" to "fix/upload-retry",
            "uncommitted" to 0,
            "ahead" to 1,
            "behind" to 0
        )
    }
    base += createdWorkspaces
    return base
}

internal fun AidenDemoFixtures.buildWorkspace(id: String, configure: (MutableMap<String, Any?>) -> Unit): MutableMap<String, Any?> {
    val known = when (id) {
        AidenDemoIds.WORKSPACE_APP -> Triple("aiden-agent", 7, mapOf<String, Any?>(
            "git" to AidenDemoJson.map(
                "isRepo" to true, "branch" to "main", "uncommitted" to 2, "ahead" to 2, "behind" to 0
            )
        ))
        WORKSPACE_DESIGN_SYSTEM -> Triple("design-system", 4, mapOf<String, Any?>(
            "git" to AidenDemoJson.map(
                "isRepo" to true, "branch" to "feat/glass-dock", "uncommitted" to 0, "ahead" to 0, "behind" to 0
            )
        ))
        WORKSPACE_MOBILE_BENCHMARKS -> Triple("mobile-benchmarks", 3, mapOf<String, Any?>(
            "git" to AidenDemoJson.map(
                "isRepo" to true, "branch" to "perf/startup", "uncommitted" to 0, "ahead" to 1, "behind" to 0
            )
        ))
        AidenDemoIds.WORKSPACE_NOTES -> Triple("Notes", 1, emptyMap())
        AidenDemoIds.WORKSPACE_NO_WORKSPACE -> Triple("No workspace", 2, mapOf("noWorkspace" to true))
        AidenDemoIds.WORKSPACE_PROTOTYPE -> Triple("Prototype", 3, emptyMap())
        AidenDemoIds.WORKSPACE_UPLOAD_RETRY -> Triple("Upload retry", 1, mapOf(
            "isManagedWorktree" to true,
            "git" to AidenDemoJson.map(
                "isRepo" to true, "branch" to "fix/upload-retry", "uncommitted" to 0, "ahead" to 1, "behind" to 0
            )
        ))
        else -> Triple(id, 1, emptyMap())
    }
    val payload = workspaceBase(id, known.first, known.second, known.third)
    configure(payload)
    workspaceOverrides[id]?.let { override ->
        for ((key, value) in override) payload[key] = value
    }
    return payload
}

internal fun AidenDemoFixtures.workspacePayload(id: String): Map<String, Any?>? =
    workspacesPayload().firstOrNull { it["id"] == id }

internal fun AidenDemoFixtures.updateWorkspace(id: String, body: JsonObject?): AidenDemoReply? {
    val existing = buildWorkspace(id) { }
    if (workspacesPayload().none { it["id"] == id }) return null
    val override = workspaceOverrides.getOrPut(id) { mutableMapOf() }
    body?.stringValue("name")?.takeIf { it.isNotBlank() }?.let {
        override["name"] = it
    }
    body?.stringValue("permission")?.takeIf { it in setOf("full", "ask", "none") }?.let {
        override["permission"] = it
    }
    body?.booleanValue("memoryEnabled")?.let { override["memoryEnabled"] = it }
    val revisionNumber = (existing["revision"] as? String)?.removePrefix("workspace_revision_")?.toIntOrNull() ?: 1
    override["revision"] = "workspace_revision_${revisionNumber + 1}"
    override["updatedAt"] = AidenDemoJson.ts(now)
    return AidenDemoReply.json(workspacePayload(id))
}

internal fun AidenDemoFixtures.createWorkspace(body: JsonObject?): AidenDemoReply {
    val mode = body?.stringValue("mode") ?: "folderless"
    val name = body?.stringValue("name")?.takeIf { it.isNotBlank() }
        ?: if (mode == "scratch") "Scratch" else "New workspace"
    val id = "workspace_demo_${createdWorkspaces.size + 1}"
    val payload = workspaceBase(id, name, 1, mapOf("isManagedWorktree" to (mode == "scratch")))
    if (mode == "scratch") {
        payload["name"] = name
    }
    createdWorkspaces += payload
    return AidenDemoReply.json(workspacePayload(id), status = 201)
}

internal fun AidenDemoFixtures.artifactsPayload(workspaceId: String): Map<String, Any?>? {
    if (workspacePayload(workspaceId) == null) return null
    val pages: List<Triple<String, String, Long>> = when (workspaceId) {
        AidenDemoIds.WORKSPACE_APP -> listOf(
            Triple("artifact_weekly_release_report", "Weekly Release Report", 1L),
            Triple(AidenDemoIds.ARTIFACT_RELEASE_CHECKLIST, "Release checklist", 2L),
            Triple("artifact_startup_latency_chart", "Startup Latency Chart", 6L),
            Triple(AidenDemoIds.ARTIFACT_WEEKLY_METRICS, "Weekly metrics", 26L),
            Triple(AidenDemoIds.ARTIFACT_CRASH_TRIAGE, "Crash triage board for the 0.30 release, by area and owner", 74L)
        )
        WORKSPACE_DESIGN_SYSTEM -> listOf(
            Triple("artifact_glass_dock_review", "Glass Dock Design Review", 5L),
            Triple("artifact_design_tokens", "Design Tokens", 30L)
        )
        WORKSPACE_MOBILE_BENCHMARKS -> listOf(
            Triple("artifact_startup_latency_chart", "Startup Latency Chart", 4L),
            Triple("artifact_benchmark_summary", "Benchmark Summary", 28L)
        )
        AidenDemoIds.WORKSPACE_NOTES -> listOf(
            Triple(AidenDemoIds.ARTIFACT_READING_LIST, "Reading list", 50L)
        )
        else -> emptyList()
    }
    val artifacts = pages.map { (id, title, hoursAgo) ->
        AidenDemoJson.map(
            "id" to id,
            "title" to title,
            "kind" to "page",
            "updatedAt" to AidenDemoJson.ts(now.minusSeconds(hoursAgo * 3600))
        )
    }
    return AidenDemoJson.map("artifacts" to artifacts)
}

internal fun AidenDemoFixtures.artifactDocument(workspaceId: String, artifactId: String, dark: Boolean): AidenDemoReply? {
    val list = artifactsPayload(workspaceId) ?: return null
    val artifacts = (list["artifacts"] as? List<*>)?.filterIsInstance<Map<*, *>>().orEmpty()
    val artifact = artifacts.firstOrNull { it["id"] == artifactId } ?: return null
    val title = artifact["title"] as? String ?: "Saved page"
    val html = when {
        artifactId == "artifact_weekly_release_report" || title == "Weekly Release Report" ->
            weeklyReleaseReportHtml(dark)
        artifactId == "artifact_startup_latency_chart" || title == "Startup Latency Chart" ->
            startupLatencyChartHtml(dark)
        else -> genericArtifactHtml(title, dark)
    }
    return AidenDemoReply.html(html)
}

private fun AidenDemoFixtures.genericArtifactHtml(title: String, dark: Boolean): String {
    val background = if (dark) "#1c1c1e" else "#ffffff"
    val text = if (dark) "#f2f2f7" else "#1c1c1e"
    val muted = if (dark) "#98989f" else "#6c6c70"
    val fill = if (dark) "#2c2c2e" else "#f2f2f7"
    val escaped = title.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    val items = listOf("Ship the build to testers", "Check the crash list", "Write the release notes")
        .joinToString("") { "<li>$it</li>" }
    return "<!doctype html><html><head><meta charset=\"utf-8\">" +
        "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">" +
        "<style>body{margin:0;padding:24px 20px;background:$background;color:$text;" +
        "font:17px/1.45 -apple-system,system-ui,sans-serif}h1{font-size:28px;line-height:1.15;margin:0 0 6px}" +
        "p{color:$muted;margin:0 0 20px}ul{list-style:none;padding:0;margin:0}" +
        "li{background:$fill;border-radius:14px;padding:14px 16px;margin:0 0 10px}</style></head>" +
        "<body><h1>$escaped</h1><p>Saved by Aiden in this workspace.</p><ul>$items</ul></body></html>"
}

private fun weeklyReleaseReportHtml(dark: Boolean): String {
    val background = if (dark) "#1c1c1e" else "#ffffff"
    val text = if (dark) "#f2f2f7" else "#1c1c1e"
    val muted = if (dark) "#98989f" else "#6c6c70"
    val fill = if (dark) "#2c2c2e" else "#f2f2f7"
    val accent = if (dark) "#7aa2ff" else "#3d6df2"
    val success = if (dark) "#5dd39e" else "#1f8f5f"
    return "<!doctype html><html><head><meta charset=\"utf-8\">" +
        "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">" +
        "<style>*{box-sizing:border-box}body{margin:0;padding:24px 20px;background:$background;color:$text;" +
        "font:16px/1.45 -apple-system,system-ui,sans-serif}.eyebrow{font-size:12px;letter-spacing:.08em;" +
        "text-transform:uppercase;color:$accent;font-weight:700;margin:0 0 6px}h1{font-size:30px;line-height:1.12;" +
        "margin:0 0 6px}p.sub{color:$muted;margin:0 0 22px}.stats{display:grid;grid-template-columns:1fr 1fr;" +
        "gap:10px;margin:0 0 24px}.stat{background:$fill;border-radius:16px;padding:14px 16px}.stat b{display:block;" +
        "font-size:26px;line-height:1.1}.stat span{color:$muted;font-size:13px}h2{font-size:18px;margin:0 0 10px}" +
        "ul{list-style:none;padding:0;margin:0 0 22px}li{background:$fill;border-radius:14px;padding:13px 16px;" +
        "margin:0 0 8px;display:flex;gap:10px;align-items:flex-start}li::before{content:\"✓\";color:$success;" +
        "font-weight:700}table{width:100%;border-collapse:collapse;font-size:14px;margin:0 0 20px}" +
        "th{text-align:left;color:$muted;font-weight:600;padding:8px 10px;border-bottom:1px solid $fill}" +
        "td{padding:10px;border-bottom:1px solid $fill}.pill{display:inline-block;padding:2px 8px;border-radius:999px;" +
        "background:$fill;font-size:12px;color:$muted}.foot{color:$muted;font-size:13px}</style></head>" +
        "<body><p class=\"eyebrow\">Weekly release report</p><h1>Weekly Release Report</h1>" +
        "<p class=\"sub\">Week 47 · Nov 18–24 · aiden-agent</p>" +
        "<div class=\"stats\"><div class=\"stat\"><b>3</b><span>Releases shipped</span></div>" +
        "<div class=\"stat\"><b>42</b><span>Commits landed</span></div>" +
        "<div class=\"stat\"><b>0</b><span>Rollbacks</span></div>" +
        "<div class=\"stat\"><b>99.98%</b><span>Uptime</span></div></div>" +
        "<h2>Shipped this week</h2><ul><li>Inline live visuals now render in chat on phones</li>" +
        "<li>Demo fixtures cover both Macs with a richer Bot roster</li>" +
        "<li>Agent Slider persists the chosen stop per chat</li></ul>" +
        "<h2>Release train</h2><table><thead><tr><th>Build</th><th>Channel</th><th>Status</th></tr></thead>" +
        "<tbody><tr><td>0.74.2</td><td>stable</td><td><span class=\"pill\">Shipped</span></td></tr>" +
        "<tr><td>0.75.0</td><td>beta</td><td><span class=\"pill\">Testing</span></td></tr>" +
        "<tr><td>0.75.1</td><td>nightly</td><td><span class=\"pill\">Queued</span></td></tr></tbody></table>" +
        "<p class=\"foot\">Generated by Aiden in this workspace · tap back to close.</p></body></html>"
}

private fun startupLatencyChartHtml(dark: Boolean): String {
    val background = if (dark) "#1c1c1e" else "#ffffff"
    val text = if (dark) "#f2f2f7" else "#1c1c1e"
    val muted = if (dark) "#98989f" else "#6c6c70"
    val fill = if (dark) "#2c2c2e" else "#f2f2f7"
    val accent = if (dark) "#7aa2ff" else "#3d6df2"
    val target = if (dark) "#ffd479" else "#b26a00"
    val bars = listOf(
        "0.73" to 2.4, "0.74" to 1.8, "0.74.1" to 1.5, "0.74.2" to 1.3, "0.75" to 1.1, "0.75.1" to 0.9
    ).mapIndexed { index, (label, seconds) ->
        val height = (seconds * 62).toInt()
        val x = 28 + index * 54
        val barColor = if (seconds <= 1.5) accent else target
        "<g><rect x=\"$x\" y=\"${170 - height}\" width=\"34\" height=\"$height\" rx=\"8\" fill=\"$barColor\"/>" +
            "<text x=\"${x + 17}\" y=\"${162 - height}\" text-anchor=\"middle\" class=\"value\">${seconds}s</text>" +
            "<text x=\"${x + 17}\" y=\"190\" text-anchor=\"middle\" class=\"label\">$label</text></g>"
    }.joinToString("")
    return "<!doctype html><html><head><meta charset=\"utf-8\">" +
        "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">" +
        "<style>*{box-sizing:border-box}body{margin:0;padding:24px 20px;background:$background;color:$text;" +
        "font:16px/1.45 -apple-system,system-ui,sans-serif}.eyebrow{font-size:12px;letter-spacing:.08em;" +
        "text-transform:uppercase;color:$accent;font-weight:700;margin:0 0 6px}h1{font-size:30px;line-height:1.12;" +
        "margin:0 0 6px}p.sub{color:$muted;margin:0 0 20px}.card{background:$fill;border-radius:18px;padding:16px;" +
        "margin:0 0 18px}svg{width:100%;height:auto;display:block}.label{fill:$muted;font-size:11px}" +
        ".value{fill:$text;font-size:12px;font-weight:600}.grid{stroke:$muted;stroke-opacity:.18;stroke-dasharray:3 4}" +
        ".target{stroke:$target;stroke-width:1.5;stroke-dasharray:5 4}.legend{display:flex;gap:16px;color:$muted;" +
        "font-size:13px;margin:0 0 18px}.dot{display:inline-block;width:9px;height:9px;border-radius:50%;margin-right:6px}" +
        "table{width:100%;border-collapse:collapse;font-size:14px}th{text-align:left;color:$muted;font-weight:600;" +
        "padding:8px 0;border-bottom:1px solid $fill}td{padding:9px 0;border-bottom:1px solid $fill}.good{color:$accent;" +
        "font-weight:600}.foot{color:$muted;font-size:13px;margin-top:18px}</style></head>" +
        "<body><p class=\"eyebrow\">Performance</p><h1>Startup Latency Chart</h1>" +
        "<p class=\"sub\">Cold start p95 by build · lower is better</p>" +
        "<div class=\"card\"><svg viewBox=\"0 0 380 210\" role=\"img\" aria-label=\"Startup latency by build\">" +
        "<line x1=\"20\" y1=\"170\" x2=\"364\" y2=\"170\" class=\"grid\"/>" +
        "<line x1=\"20\" y1=\"77\" x2=\"364\" y2=\"77\" class=\"target\"/>" +
        "<text x=\"314\" y=\"70\" class=\"label\" fill=\"$target\">1.5s target</text>$bars</svg></div>" +
        "<div class=\"legend\"><span><i class=\"dot\" style=\"background:$accent\"></i>Under target</span>" +
        "<span><i class=\"dot\" style=\"background:$target\"></i>Over target</span></div>" +
        "<table><thead><tr><th>Build</th><th>Cold start p95</th><th>Δ vs previous</th></tr></thead>" +
        "<tbody><tr><td>0.74.2</td><td>1.3s</td><td class=\"good\">−0.2s</td></tr>" +
        "<tr><td>0.75</td><td>1.1s</td><td class=\"good\">−0.2s</td></tr>" +
        "<tr><td>0.75.1</td><td>0.9s</td><td class=\"good\">−0.2s</td></tr></tbody></table>" +
        "<p class=\"foot\">Measured on mobile-benchmarks · 20 runs per build.</p></body></html>"
}

internal fun AidenDemoFixtures.visualDocument(chatId: String, visualId: String, dark: Boolean): String? {
    if (chatId != AidenDemoIds.CHAT_STUDIO_1 || visualId != AidenDemoIds.VISUAL_WEEKLY) return null
    val background = if (dark) "#1c1c1e" else "#ffffff"
    val text = if (dark) "#f2f2f7" else "#1c1c1e"
    val muted = if (dark) "#98989f" else "#6c6c70"
    val bar = if (dark) "#7aa2ff" else "#3d6df2"
    val values = listOf("Mon" to 42, "Tue" to 38, "Wed" to 17, "Thu" to 9, "Fri" to 4)
    val bars = values.mapIndexed { index, (day, value) ->
        val height = value * 3
        "<g transform=\"translate(${index * 58 + 8},0)\">" +
            "<rect y=\"${140 - height}\" width=\"40\" height=\"$height\" rx=\"6\" fill=\"$bar\" onclick=\"ask('$day')\"/>" +
            "<text x=\"20\" y=\"160\" text-anchor=\"middle\">$day</text>" +
            "<text x=\"20\" y=\"${132 - height}\" text-anchor=\"middle\" class=\"v\">$value</text></g>"
    }.joinToString("")
    return "<!doctype html><html><head><meta charset=\"utf-8\">" +
        "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">" +
        "<style>html,body{margin:0;background:$background;color:$text;font:15px/1.4 -apple-system,system-ui,sans-serif}" +
        "main{padding:16px}h2{font-size:17px;margin:0 0 4px}p{color:$muted;margin:0 0 12px}" +
        "svg{width:100%;height:auto;display:block}text{fill:$muted;font-size:12px}.v{fill:$text;font-weight:600}</style></head>" +
        "<body><main id=\"root\"><h2>Upload retries this week</h2><p>Retries per day after the Tuesday fix.</p>" +
        "<svg viewBox=\"0 -16 296 186\">$bars</svg></main><script>" +
        "const post = (m) => { const bridge = window.AidenVisualBridge || (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.aidenVisual); if (bridge) bridge.postMessage(JSON.stringify(m)); };" +
        "function ask(day) { post({ type: \"prompt\", text: \"Why did retries change on \" + day + \"?\" }); }" +
        "const report = () => post({ type: \"resize\", height: Math.ceil(document.getElementById(\"root\").getBoundingClientRect().height) });" +
        "new ResizeObserver(report).observe(document.getElementById(\"root\")); report();" +
        "setTimeout(() => post({ type: \"ready\" }), 400);" +
        "</script></body></html>"
}

private val gitReviewFixtures = listOf(
    DemoGitFixture(
        path = "Sources/Upload/Uploader.swift",
        status = "modified",
        staged = false,
        additions = 12,
        deletions = 4,
        diff = """
            @@ -38,9 +38,17 @@ final class Uploader {
                 func upload(_ chunk: Chunk) async throws {
            -        try await send(chunk)
            -        progress.advance(by: chunk.count)
            -        log.debug("sent \(chunk.id)")
            -        await store.markSent(chunk)
            +        for attempt in 1...3 {
            +            do {
            +                try await send(chunk)
            +                progress.advance(by: chunk.count)
            +                await store.markSent(chunk)
            +                return
            +            } catch where attempt < 3 {
            +                log.debug("retrying \(chunk.id)")
            +                try await Task.sleep(for: .seconds(attempt))
            +            }
            +        }
            +        throw UploadError.gaveUp
                 }
            """.trimIndent()
    ),
    DemoGitFixture(
        path = "docs/release-notes.md",
        status = "added",
        staged = true,
        additions = 18,
        deletions = 0,
        diff = """
            @@ -0,0 +1,18 @@
            +# Release notes
            +
            +## Upload retry
            +
            +Uploads that drop on a weak connection now try again
            +up to three times before they stop.
            +
            +- Each retry waits a little longer than the last.
            +- Progress keeps counting from where it stopped.
            +- A chunk that was sent is never sent twice.
            +
            +## Known issues
            +
            +- A cancelled upload still waits for its last retry.
            +- Retries don't yet respect Low Data Mode.
            +
            +See the upload guide for the settings that
            +change how long a retry waits.
            """.trimIndent()
    ),
    DemoGitFixture(
        path = "Sources/Upload/RetryPolicy.swift",
        status = "added",
        staged = false,
        additions = 14,
        deletions = 0,
        diff = """
            @@ -0,0 +1,14 @@
            +import Foundation
            +
            +/// How long an upload waits before it tries a chunk again.
            +struct RetryPolicy: Sendable {
            +    var attempts = 3
            +    var base: Duration = .seconds(1)
            +
            +    func delay(after attempt: Int) -> Duration {
            +        base * attempt
            +    }
            +
            +    static let standard = RetryPolicy()
            +}
            +
            """.trimIndent()
    )
)

private data class DemoGitFixture(
    val path: String,
    val status: String,
    val staged: Boolean,
    val additions: Int,
    val deletions: Int,
    val diff: String
)

private fun AidenDemoFixtures.workspaceBranch(workspaceId: String): String {
    val workspace = workspacePayload(workspaceId)
    val git = workspace?.get("git") as? Map<*, *>
    return (git?.get("branch") as? String)?.takeIf { it.isNotBlank() } ?: "main"
}

private fun AidenDemoFixtures.gitFixtureFor(fileId: String?): DemoGitFixture =
    gitReviewFixtures.firstOrNull { AidenDemoContent.fileId(it.path) == fileId } ?: gitReviewFixtures.first()

internal fun AidenDemoFixtures.gitReviewFiles(): List<Map<String, Any?>> =
    gitReviewFixtures.take(2).map { fixture ->
        AidenDemoJson.map(
            "id" to AidenDemoContent.fileId(fixture.path),
            "displayPath" to fixture.path,
            "status" to fixture.status,
            "staged" to fixture.staged,
            "additions" to fixture.additions,
            "deletions" to fixture.deletions
        )
    }

internal fun AidenDemoFixtures.gitDiffPaylod(fileId: String?): Map<String, Any?> {
    val fixture = gitFixtureFor(fileId)
    return AidenDemoJson.map(
        "kind" to "diff",
        "displayPath" to fixture.path,
        "truncated" to false,
        "diff" to fixture.diff
    )
}

internal fun AidenDemoFixtures.gitEnvelope(
    operation: String,
    result: Map<String, Any?>,
    snapshotId: String = "snap_demo_01",
    capability: Boolean = true
): Map<String, Any?> {
    val payload = AidenDemoJson.map(
        "operationId" to "op_$operation",
        "status" to "snapshot",
        "snapshotId" to snapshotId,
        "result" to result
    )
    if (capability) payload["capability"] = AidenDemoJson.map("allowed" to true)
    return payload
}

internal fun AidenDemoFixtures.gitReviewPayload(workspaceId: String = AidenDemoIds.WORKSPACE_APP): Map<String, Any?> {
    val workspace = workspacePayload(workspaceId)
    val git = workspace?.get("git") as? Map<*, *>
    val branch = workspaceBranch(workspaceId)
    val uncommitted = (git?.get("uncommitted") as? Number)?.toInt() ?: 0
    return gitEnvelope(
        "review_01",
        AidenDemoJson.map(
            "kind" to "review",
            "branch" to branch,
            "uncommitted" to uncommitted,
            "files" to if (uncommitted > 0) gitReviewFiles() else emptyList<Any?>()
        )
    )
}

internal fun AidenDemoFixtures.gitBranchesPayload(workspaceId: String = AidenDemoIds.WORKSPACE_APP): Map<String, Any?> = gitEnvelope(
    "branches_01",
    AidenDemoJson.map(
        "kind" to "branches",
        "current" to workspaceBranch(workspaceId),
        "branches" to listOf("main", "feat/glass-dock", "perf/startup", "fix/upload-retry")
    )
)

internal fun AidenDemoFixtures.gitPushCapabilityPayload(workspaceId: String = AidenDemoIds.WORKSPACE_APP): Map<String, Any?> = gitEnvelope(
    "push_01",
    AidenDemoJson.map(
        "kind" to "push-capability",
        "allowed" to true,
        "remote" to "origin",
        "branch" to workspaceBranch(workspaceId)
    )
)

internal fun AidenDemoFixtures.gitWorktreesPayload(): Map<String, Any?> = AidenDemoJson.map(
    "operationId" to "op_worktrees_01",
    "status" to "snapshot",
    "result" to AidenDemoJson.map(
        "kind" to "worktrees",
        "worktrees" to listOf(
            AidenDemoJson.map(
                "id" to AidenDemoIds.WORKSPACE_APP, "name" to "aiden-agent",
                "branch" to "main", "managed" to false
            ),
            AidenDemoJson.map(
                "id" to WORKSPACE_DESIGN_SYSTEM, "name" to "design-system",
                "branch" to "feat/glass-dock", "managed" to false
            ),
            AidenDemoJson.map(
                "id" to AidenDemoIds.WORKSPACE_UPLOAD_RETRY, "name" to "Upload retry",
                "branch" to "fix/upload-retry", "managed" to true
            )
        )
    )
)

internal fun AidenDemoFixtures.gitDiffPayload(workspaceId: String, fileId: String?): Map<String, Any?> =
    gitEnvelope("diff_01", gitDiffPaylod(fileId), capability = false)

internal fun AidenDemoFixtures.gitMutationPayload(operation: String, message: String, branch: String? = "main", extra: Map<String, Any?> = emptyMap()): Map<String, Any?> {
    val result = AidenDemoJson.map("kind" to "mutation", "message" to message)
    branch?.let { result["branch"] = it }
    for ((key, value) in extra) result[key] = value
    return AidenDemoJson.map(
        "operationId" to "op_$operation",
        "status" to "succeeded",
        "result" to result
    )
}

internal fun AidenDemoFixtures.gitComparePayload(baseRef: String?, workspaceId: String = AidenDemoIds.WORKSPACE_APP): Map<String, Any?> {
    val base = baseRef?.takeIf { it.isNotBlank() } ?: "main"
    val comparison = "cmp_demo_01"
    return AidenDemoJson.map(
        "operationId" to "op_compare_01",
        "status" to "snapshot",
        "snapshotId" to comparison,
        "result" to AidenDemoJson.map(
            "kind" to "comparison",
            "comparisonId" to comparison,
            "base" to base,
            "head" to workspaceBranch(workspaceId),
            "files" to gitReviewFixtures.map { fixture ->
                AidenDemoJson.map(
                    "id" to AidenDemoContent.fileId(fixture.path),
                    "displayPath" to fixture.path,
                    "status" to fixture.status,
                    "additions" to fixture.additions,
                    "deletions" to fixture.deletions
                )
            }
        )
    )
}

internal fun AidenDemoFixtures.gitComparisonDiffPayload(comparisonId: String?, fileId: String?): Map<String, Any?> = AidenDemoJson.map(
    "operationId" to "op_comparison_diff_01",
    "status" to "snapshot",
    "snapshotId" to (comparisonId?.takeIf { it.isNotBlank() } ?: "cmp_demo_01"),
    "result" to gitDiffPaylod(fileId)
)

internal data class DemoFile(val path: String, val kind: String, val content: String?)

internal fun AidenDemoFixtures.demoFileTree(workspaceId: String): List<DemoFile> = when (workspaceId) {
    AidenDemoIds.WORKSPACE_APP -> listOf(
        DemoFile("README.md", "file", workspaceFiles[workspaceId]?.get("README.md")),
        DemoFile("Sources", "directory", null),
        DemoFile("Sources/Upload", "directory", null),
        DemoFile("Sources/Upload/Uploader.swift", "file", workspaceFiles[workspaceId]?.get("Sources/Upload/Uploader.swift")),
        DemoFile("Sources/Upload/RetryPolicy.swift", "file", workspaceFiles[workspaceId]?.get("Sources/Upload/RetryPolicy.swift")),
        DemoFile("docs", "directory", null),
        DemoFile("docs/release-notes.md", "file", workspaceFiles[workspaceId]?.get("docs/release-notes.md"))
    )
    WORKSPACE_DESIGN_SYSTEM -> listOf(
        DemoFile("README.md", "file", workspaceFiles[workspaceId]?.get("README.md")),
        DemoFile("tokens.css", "file", workspaceFiles[workspaceId]?.get("tokens.css"))
    )
    WORKSPACE_MOBILE_BENCHMARKS -> listOf(
        DemoFile("README.md", "file", workspaceFiles[workspaceId]?.get("README.md")),
        DemoFile("benchmarks/startup.md", "file", workspaceFiles[workspaceId]?.get("benchmarks/startup.md"))
    )
    AidenDemoIds.WORKSPACE_NOTES -> listOf(
        DemoFile("Reading list.md", "file", workspaceFiles[workspaceId]?.get("Reading list.md"))
    )
    else -> emptyList()
}

internal fun AidenDemoFixtures.configureDemoWorkspaceFiles() {
    workspaceFiles.getOrPut(AidenDemoIds.WORKSPACE_APP) { linkedMapOf() }.apply {
        putIfAbsent(
            "Sources/Upload/RetryPolicy.swift",
            "import Foundation\n\nstruct RetryPolicy: Sendable {\n    var attempts = 3\n    var base: Duration = .seconds(1)\n}\n"
        )
        putIfAbsent(
            "docs/release-notes.md",
            "# Release notes\n\n## Upload retry\n\nUploads retry a timed-out chunk up to three times.\n"
        )
    }
    workspaceFiles[WORKSPACE_DESIGN_SYSTEM] = linkedMapOf(
        "README.md" to "# design-system\n\nTokens and components for the Glass Dock shell.\n",
        "tokens.css" to ":root {\n  --dock-radius: 22px;\n  --dock-glass: rgba(255, 255, 255, 0.72);\n}\n"
    )
    workspaceFiles[WORKSPACE_MOBILE_BENCHMARKS] = linkedMapOf(
        "README.md" to "# mobile-benchmarks\n\nStartup latency benchmarks for the Android and iOS shells.\n",
        "benchmarks/startup.md" to "# Startup latency\n\n| Build | p95 |\n| --- | --- |\n| 0.75.1 | 0.9s |\n"
    )
}

internal fun AidenDemoFixtures.fileEntryId(path: String): String = AidenDemoContent.fileId(path)

internal fun AidenDemoFixtures.workspaceFilesFull(workspaceId: String): Map<String, Any?>? {
    if (workspacePayload(workspaceId) == null) return null
    val entries = demoFileTree(workspaceId).map { file ->
        val payload = AidenDemoJson.map(
            "id" to fileEntryId(file.path),
            "displayPath" to file.path,
            "name" to file.path.substringAfterLast('/'),
            "kind" to file.kind
        )
        file.content?.let {
            payload["size"] = it.length
            payload["language"] = if (file.path.endsWith(".swift")) "swift" else if (file.path.endsWith(".md")) "markdown" else ""
        }
        payload
    }
    return AidenDemoJson.map(
        "snapshotId" to "file_snapshot_demo_01",
        "entries" to entries,
        "truncated" to false,
        "maxEntries" to 4_000,
        "maxDepth" to 20
    )
}

internal fun AidenDemoFixtures.workspaceFilesPage(workspaceId: String, directoryId: String?, cursor: String?): Map<String, Any?>? {
    if (workspacePayload(workspaceId) == null) return null
    val tree = demoFileTree(workspaceId)
    val directoryPath = when (directoryId) {
        null -> ""
        else -> tree.firstOrNull { fileEntryId(it.path) == directoryId && it.kind == "directory" }?.path ?: return null
    }
    if (cursor != null) {
        // One page holds every direct child for the demo tree.
        return null
    }
    val entries = tree.filter { file ->
        file.path != directoryPath &&
            file.path.substringBeforeLast('/', "") == directoryPath
    }.map { file ->
        val payload = AidenDemoJson.map(
            "id" to fileEntryId(file.path),
            "displayPath" to file.path,
            "name" to file.path.substringAfterLast('/'),
            "kind" to file.kind
        )
        file.content?.let {
            payload["size"] = it.length
            payload["language"] = if (file.path.endsWith(".swift")) "swift" else if (file.path.endsWith(".md")) "markdown" else ""
        }
        payload
    }
    return AidenDemoJson.map(
        "snapshotId" to "file_snapshot_demo_01",
        "entries" to entries,
        "truncated" to false,
        "maxEntries" to 4_000,
        "maxDepth" to 20,
        "directoryPath" to directoryPath
    )
}

internal fun AidenDemoFixtures.workspaceFileDocument(workspaceId: String, fileId: String): AidenDemoReply {
    val tree = demoFileTree(workspaceId)
    val file = tree.firstOrNull { fileEntryId(it.path) == fileId && it.kind == "file" } ?: return notFound()
    val version = "sha256:" + AidenDemoContent.base64Url(AidenDemoContent.sha256(file.content.orEmpty()))
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "id" to fileEntryId(file.path),
            "displayPath" to file.path,
            "content" to (file.content ?: ""),
            "version" to version,
            "truncated" to false
        )
    )
}

internal fun AidenDemoFixtures.workspaceFileByPath(workspaceId: String, path: String): AidenDemoReply {
    val tree = demoFileTree(workspaceId)
    val file = tree.firstOrNull { it.path == path && it.kind == "file" } ?: return notFound()
    return workspaceFileDocument(workspaceId, fileEntryId(file.path))
}

internal fun AidenDemoFixtures.writeWorkspaceFile(workspaceId: String, fileId: String, body: JsonObject?): AidenDemoReply {
    val tree = demoFileTree(workspaceId)
    val file = tree.firstOrNull { fileEntryId(it.path) == fileId && it.kind == "file" } ?: return notFound()
    val content = body?.stringValue("content") ?: return invalidRequest("Missing content")
    workspaceFiles.getOrPut(workspaceId) { linkedMapOf() }[file.path] = content
    val version = "sha256:" + AidenDemoContent.base64Url(AidenDemoContent.sha256(content))
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "id" to fileEntryId(file.path),
            "displayPath" to file.path,
            "content" to content,
            "version" to version,
            "truncated" to false
        )
    )
}
