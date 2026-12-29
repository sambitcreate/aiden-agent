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

internal fun AidenDemoFixtures.workspacesPayload(): List<Map<String, Any?>> {
    val base = mutableListOf<Map<String, Any?>>()
    base += buildWorkspace(AidenDemoIds.WORKSPACE_APP) { payload ->
        payload["name"] = "Aiden Agent"
        payload["git"] = AidenDemoJson.map(
            "isRepo" to true,
            "branch" to "feature/mobile",
            "uncommitted" to 2,
            "ahead" to 2,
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
        AidenDemoIds.WORKSPACE_APP -> Triple("Aiden Agent", 7, mapOf<String, Any?>(
            "git" to AidenDemoJson.map("isRepo" to true, "branch" to "feature/mobile", "uncommitted" to 2)
        ))
        AidenDemoIds.WORKSPACE_NOTES -> Triple("Notes", 1, emptyMap())
        AidenDemoIds.WORKSPACE_NO_WORKSPACE -> Triple("No workspace", 2, mapOf("noWorkspace" to true))
        AidenDemoIds.WORKSPACE_PROTOTYPE -> Triple("Prototype", 3, emptyMap())
        AidenDemoIds.WORKSPACE_UPLOAD_RETRY -> Triple("Upload retry", 1, mapOf(
            "isManagedWorktree" to true,
            "git" to AidenDemoJson.map("isRepo" to true, "branch" to "fix/upload-retry", "uncommitted" to 0)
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
            Triple(AidenDemoIds.ARTIFACT_RELEASE_CHECKLIST, "Release checklist", 2L),
            Triple(AidenDemoIds.ARTIFACT_WEEKLY_METRICS, "Weekly metrics", 26L),
            Triple(AidenDemoIds.ARTIFACT_CRASH_TRIAGE, "Crash triage board for the 0.30 release, by area and owner", 74L)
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
    val background = if (dark) "#1c1c1e" else "#ffffff"
    val text = if (dark) "#f2f2f7" else "#1c1c1e"
    val muted = if (dark) "#98989f" else "#6c6c70"
    val fill = if (dark) "#2c2c2e" else "#f2f2f7"
    val escaped = title.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    val items = listOf("Ship the build to testers", "Check the crash list", "Write the release notes")
        .joinToString("") { "<li>$it</li>" }
    val html = "<!doctype html><html><head><meta charset=\"utf-8\">" +
        "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">" +
        "<style>body{margin:0;padding:24px 20px;background:$background;color:$text;" +
        "font:17px/1.45 -apple-system,system-ui,sans-serif}h1{font-size:28px;line-height:1.15;margin:0 0 6px}" +
        "p{color:$muted;margin:0 0 20px}ul{list-style:none;padding:0;margin:0}" +
        "li{background:$fill;border-radius:14px;padding:14px 16px;margin:0 0 10px}</style></head>" +
        "<body><h1>$escaped</h1><p>Saved by Aiden in this workspace.</p><ul>$items</ul></body></html>"
    return AidenDemoReply.html(html)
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

private val gitReviewPath = "Sources/Upload/Uploader.swift"

private val gitNotesPath = "docs/release-notes.md"

internal fun AidenDemoFixtures.gitReviewFiles(): List<Map<String, Any?>> = listOf(
    AidenDemoJson.map(
        "id" to AidenDemoContent.fileId(gitReviewPath),
        "displayPath" to gitReviewPath,
        "status" to "modified",
        "staged" to false,
        "additions" to 12,
        "deletions" to 4
    ),
    AidenDemoJson.map(
        "id" to AidenDemoContent.fileId(gitNotesPath),
        "displayPath" to gitNotesPath,
        "status" to "added",
        "staged" to true,
        "additions" to 18,
        "deletions" to 0
    )
)

internal fun AidenDemoFixtures.gitDiffPaylod(fileId: String?): Map<String, Any?> {
    val path = when (fileId) {
        AidenDemoContent.fileId(gitNotesPath) -> gitNotesPath
        else -> gitReviewPath
    }
    val diff = if (path == gitNotesPath) {
        "@@ -0,0 +1,18 @@\n+# Release notes\n+\n+## Upload retry\n+\n+Uploads that drop on a weak connection now try again\n+up to three times before they stop."
    } else {
        "@@ -38,9 +38,17 @@ final class Uploader {\n     func upload(_ chunk: Chunk) async throws {\n-        try await send(chunk)\n+        for attempt in 1...3 {\n+            try await send(chunk)\n+        }\n     }"
    }
    return AidenDemoJson.map(
        "kind" to "diff",
        "displayPath" to path,
        "truncated" to false,
        "diff" to diff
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

internal fun AidenDemoFixtures.gitReviewPayload(): Map<String, Any?> = gitEnvelope(
    "review_01",
    AidenDemoJson.map(
        "kind" to "review",
        "branch" to "feature/mobile",
        "uncommitted" to 2,
        "files" to gitReviewFiles()
    )
)

internal fun AidenDemoFixtures.gitBranchesPayload(): Map<String, Any?> = gitEnvelope(
    "branches_01",
    AidenDemoJson.map(
        "kind" to "branches",
        "current" to "feature/mobile",
        "branches" to listOf("main", "feature/mobile", "fix/upload-retry")
    )
)

internal fun AidenDemoFixtures.gitPushCapabilityPayload(): Map<String, Any?> = gitEnvelope(
    "push_01",
    AidenDemoJson.map(
        "kind" to "push-capability",
        "allowed" to true,
        "remote" to "origin",
        "branch" to "feature/mobile"
    )
)

internal fun AidenDemoFixtures.gitWorktreesPayload(): Map<String, Any?> = AidenDemoJson.map(
    "operationId" to "op_worktrees_01",
    "status" to "snapshot",
    "result" to AidenDemoJson.map(
        "kind" to "worktrees",
        "worktrees" to listOf(
            AidenDemoJson.map(
                "id" to AidenDemoIds.WORKSPACE_APP, "name" to "Aiden Agent",
                "branch" to "feature/mobile", "managed" to false
            ),
            AidenDemoJson.map(
                "id" to AidenDemoIds.WORKSPACE_UPLOAD_RETRY, "name" to "Upload retry",
                "branch" to "fix/upload-retry", "managed" to true
            )
        )
    )
)

internal fun AidenDemoFixtures.gitDiffPayload(fileId: String?): Map<String, Any?> =
    gitEnvelope("diff_01", gitDiffPaylod(fileId), capability = false)

internal fun AidenDemoFixtures.gitMutationPayload(operation: String, message: String, branch: String? = "feature/mobile", extra: Map<String, Any?> = emptyMap()): Map<String, Any?> {
    val result = AidenDemoJson.map("kind" to "mutation", "message" to message)
    branch?.let { result["branch"] = it }
    for ((key, value) in extra) result[key] = value
    return AidenDemoJson.map(
        "operationId" to "op_$operation",
        "status" to "succeeded",
        "result" to result
    )
}

internal fun AidenDemoFixtures.gitComparePayload(baseRef: String?): Map<String, Any?> {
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
            "head" to "feature/mobile",
            "files" to listOf(
                AidenDemoJson.map(
                    "id" to AidenDemoContent.fileId(gitReviewPath),
                    "displayPath" to gitReviewPath,
                    "status" to "modified",
                    "additions" to 12,
                    "deletions" to 4
                ),
                AidenDemoJson.map(
                    "id" to AidenDemoContent.fileId(gitNotesPath),
                    "displayPath" to gitNotesPath,
                    "status" to "added",
                    "additions" to 18,
                    "deletions" to 0
                )
            )
        )
    )
}

internal fun AidenDemoFixtures.gitComparisonDiffPayload(fileId: String?): Map<String, Any?> = AidenDemoJson.map(
    "operationId" to "op_comparison_diff_01",
    "status" to "snapshot",
    "snapshotId" to "cmp_demo_01",
    "result" to gitDiffPaylod(fileId)
)

internal data class DemoFile(val path: String, val kind: String, val content: String?)

internal fun AidenDemoFixtures.demoFileTree(workspaceId: String): List<DemoFile> = when (workspaceId) {
    AidenDemoIds.WORKSPACE_APP -> listOf(
        DemoFile("README.md", "file", workspaceFiles[workspaceId]?.get("README.md")),
        DemoFile("Sources", "directory", null),
        DemoFile("Sources/Upload", "directory", null),
        DemoFile("Sources/Upload/Uploader.swift", "file", workspaceFiles[workspaceId]?.get("Sources/Upload/Uploader.swift")),
        DemoFile("docs", "directory", null),
        DemoFile("docs/release-notes.md", "file", workspaceFiles[workspaceId]?.get("docs/release-notes.md"))
    )
    AidenDemoIds.WORKSPACE_NOTES -> listOf(
        DemoFile("Reading list.md", "file", workspaceFiles[workspaceId]?.get("Reading list.md"))
    )
    else -> emptyList()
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
