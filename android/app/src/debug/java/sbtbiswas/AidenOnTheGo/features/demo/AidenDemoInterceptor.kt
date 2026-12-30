package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.intOrNull
import okhttp3.Call
import okhttp3.Interceptor
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.MediaType.Companion.toMediaTypeOrNull
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import okio.BufferedSource
import okio.Source
import okio.Timeout
import okio.buffer
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import java.io.IOException
import java.time.Instant
import java.util.Base64
import java.util.Locale

/**
 * In-process HTTP answers for the explicit demo launch. It only answers
 * `https://demo-*.aiden.local`; every other request fails closed with an
 * [IOException] instead of falling through to an unpinned client. Responses are
 * shaped exactly like the Aiden Remote v1 wire so the real
 * [sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient] decoders validate every payload.
 */
class AidenDemoInterceptor internal constructor(internal val world: AidenDemoWorld) : Interceptor {
    private val json = Json { ignoreUnknownKeys = true; explicitNulls = false }
    private val attachmentCounter = java.util.concurrent.atomic.AtomicInteger(0)

    override fun intercept(chain: Interceptor.Chain): Response {
        val request = chain.request()
        if (!isDemoRequest(request)) {
            throw IOException("Demo client blocks non-demo host: ${request.url.host}")
        }
        val fixture = world.fixtureForHost(request.url.host)
            ?: return buildResponse(
                request,
                AidenDemoReply.json(
                    mapOf(
                        "error" to mapOf(
                            "code" to "not_found",
                            "message" to "No demo machine answers at this address.",
                            "requestId" to "request_demo_unknown_host",
                            "retryable" to false
                        )
                    ),
                    status = 404
                )
            )
        return try {
            handle(request, fixture, chain.call())
        } catch (_: IllegalArgumentException) {
            buildResponse(request, fixture.invalidRequest("That request is not valid for the demo machine."))
        }
    }

    private fun isDemoRequest(request: Request): Boolean {
        val url = request.url
        return url.isHttps &&
            url.port == 443 &&
            url.username.isEmpty() &&
            url.password.isEmpty() &&
            url.host.startsWith("demo-") &&
            url.host.endsWith(".aiden.local")
    }

    private fun handle(request: Request, fixture: AidenDemoFixtures, call: Call): Response {
        val method = request.method.uppercase(Locale.US)
        val path = request.url.encodedPath
        val base = AidenRemoteProtocol.BASE_PATH
        val segments: List<String> = when {
            path == base -> emptyList()
            path.startsWith("$base/") -> request.url.pathSegments.drop(3)
            else -> request.url.pathSegments
        }
        val rawBody = readBody(request)
        val contentType = request.body?.contentType()?.toString().orEmpty()
        val body: JsonObject? = if (rawBody.isEmpty()) {
            null
        } else if (contentType.contains("json", ignoreCase = true) || contentType.isEmpty()) {
            val parsed = runCatching { json.parseToJsonElement(String(rawBody, Charsets.UTF_8)) }.getOrNull()
            if (parsed == null || parsed !is JsonObject) {
                return synchronized(fixture) {
                    buildResponse(request, fixture.invalidRequest("That request body is not a JSON object."))
                }
            }
            parsed
        } else {
            null
        }
        val reply = synchronized(fixture) {
            respond(fixture, method, segments, request, body, rawBody, call)
        }
        return if (reply is DemoHeldSse) {
            holdingSseResponse(request, reply, call)
        } else {
            buildResponse(request, reply as AidenDemoReply)
        }
    }

    private data class DemoHeldSse(
        val initial: String,
        val poll: (() -> String)? = null
    )

    private fun respond(
        fixture: AidenDemoFixtures,
        method: String,
        segments: List<String>,
        request: Request,
        body: JsonObject?,
        rawBody: ByteArray,
        call: Call
    ): Any {
        if (method == "GET" && segments == listOf("health")) {
            return AidenDemoReply.json(mapOf("ok" to true, "protocolVersion" to 1))
        }
        if (method == "GET" && segments == listOf("host-health")) {
            return AidenDemoReply.json(
                mapOf(
                    "ok" to true,
                    "protocolVersion" to 1,
                    "instanceId" to fixture.spec.instanceId,
                    "displayName" to fixture.spec.displayName,
                    "platform" to "mac",
                    "contractRevision" to 77,
                    "pairingRequests" to true
                )
            )
        }
        if (segments.isEmpty()) return fixture.notFound()
        when (segments[0]) {
            "server" -> return handleServer(fixture, method, segments, body)
            "device" -> return handleDevice(fixture, method, segments, body)
            "workspaces" -> return handleWorkspaces(fixture, method, segments, request, body)
            "workspace-browser" -> return handleBrowser(fixture, method, segments, request, body)
            "chat-summaries" -> if (method == "GET") {
                val limit = request.url.queryParameter("limit")?.toIntOrNull() ?: AidenRemoteProtocol.DEFAULT_CHAT_SUMMARY_PAGE_SIZE
                return AidenDemoReply.json(fixture.chatSummariesPayload(limit, request.url.queryParameter("cursor")))
            }
            "chats" -> return handleChats(fixture, method, segments, request, body, call)
            "runs" -> return handleRuns(fixture, method, segments, request, body, call)
            "streams" -> return handleStreams(fixture, method, segments, request, body, call)
            "approvals" -> return handleGenericApproval(fixture, method, segments, body)
            "questions" -> return handleGenericQuestion(fixture, method, segments, body)
            "bots" -> return handleBots(fixture, method, segments, request, body, rawBody, call)
            "bot-conversations" -> return handleBotConversations(fixture, method, segments, request, body)
            "bot-capabilities" -> if (method == "GET") return AidenDemoReply.json(fixture.botCapabilityCatalogPayload())
            "bot-presets" -> if (method == "GET") return AidenDemoReply.json(fixture.botPresetsPayload())
            "models" -> if (method == "GET") return AidenDemoReply.json(fixture.modelCatalogPayload())
            "providers" -> if (method == "POST") return fixture.createProviderReceipt(body)
            "memory" -> if (segments == listOf("memory", "settings")) {
                return when (method) {
                    "GET" -> AidenDemoReply.json(fixture.memorySettingsPayload())
                    "PATCH" -> AidenDemoReply.json(fixture.updateMemorySettings(body))
                    else -> methodNotAllowed(fixture)
                }
            }
            "spending" -> if (segments == listOf("spending", "bots") && method == "GET") {
                return AidenDemoReply.json(fixture.botSpendingPayload())
            }
            "usage" -> if (method == "GET") {
                val range = request.url.queryParameter("range") ?: "30d"
                return AidenDemoReply.json(fixture.usagePayload(range))
            }
            "scheduled-tasks" -> return handleScheduled(fixture, method, segments, request, body)
            "read-aloud" -> if (method == "GET") {
                return AidenDemoReply.json(fixture.readAloudStatusPayload(null))
            }
            "speech" -> return handleSpeech(fixture, method, segments, body)
            "live" -> return handleLiveVoice(fixture, method, segments, request, rawBody, call)
            "inbox" -> if (segments == listOf("inbox", "events") && method == "GET") {
                return heldSse(sseReadyOnly())
            }
        }
        return fixture.notFound()
    }

    // MARK: - Server and settings

    private fun handleServer(fixture: AidenDemoFixtures, method: String, segments: List<String>, body: JsonObject?): AidenDemoReply {
        if (segments == listOf("server") && method == "GET") {
            return AidenDemoReply.json(fixture.serverPayload())
        }
        if (segments == listOf("server", "keep-awake")) {
            return when (method) {
                "GET" -> AidenDemoReply.json(fixture.keepAwakePayload())
                "PATCH" -> AidenDemoReply.json(fixture.updateKeepAwake(body))
                else -> methodNotAllowed(fixture)
            }
        }
        return fixture.notFound()
    }

    private fun handleDevice(fixture: AidenDemoFixtures, method: String, segments: List<String>, body: JsonObject?): AidenDemoReply {
        if (segments == listOf("device", "capabilities") && method == "POST") {
            val accepts = body?.arrayAt("accepts")
                ?.mapNotNull { (it as? JsonPrimitive)?.takeIf { primitive -> primitive.isString }?.content }
                .orEmpty()
            return AidenDemoReply.json(fixture.applyCapabilities(accepts))
        }
        return fixture.notFound()
    }

    // MARK: - Workspaces, Git and files

    private fun handleWorkspaces(
        fixture: AidenDemoFixtures,
        method: String,
        segments: List<String>,
        request: Request,
        body: JsonObject?
    ): AidenDemoReply {
        if (segments == listOf("workspaces")) {
            return when (method) {
                "GET" -> AidenDemoReply.json(mapOf("workspaces" to fixture.workspacesPayload()))
                "POST" -> fixture.createWorkspace(body)
                else -> methodNotAllowed(fixture)
            }
        }
        if (segments.size < 2) return fixture.notFound()
        val workspaceId = segments[1]
        if (segments.size == 2) {
            return when (method) {
                "GET" -> fixture.workspacePayload(workspaceId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
                "PATCH" -> fixture.updateWorkspace(workspaceId, body) ?: fixture.notFound()
                "DELETE" -> if (fixture.workspacePayload(workspaceId) != null) AidenDemoReply.empty(204) else fixture.notFound()
                else -> methodNotAllowed(fixture)
            }
        }
        val rest = segments.drop(2)
        when {
            rest == listOf("artifacts") && method == "GET" -> {
                return fixture.artifactsPayload(workspaceId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            }
            rest.size == 3 && rest[0] == "artifacts" && rest[2] == "document" && method == "GET" -> {
                val dark = request.url.queryParameter("scheme") == "dark"
                return fixture.artifactDocument(workspaceId, rest[1], dark) ?: fixture.notFound()
            }
            rest.firstOrNull() == "git" -> return handleGit(fixture, workspaceId, method, rest.drop(1), body)
            rest.firstOrNull() == "files" -> return handleWorkspaceFiles(fixture, workspaceId, method, rest.drop(1), request, body)
        }
        return fixture.notFound()
    }

    private fun handleGit(
        fixture: AidenDemoFixtures,
        workspaceId: String,
        method: String,
        rest: List<String>,
        body: JsonObject?
    ): AidenDemoReply {
        if (fixture.workspacePayload(workspaceId) == null) return fixture.notFound()
        val action = rest.firstOrNull() ?: return fixture.notFound()
        return when {
            method == "GET" && action == "review" -> AidenDemoReply.json(fixture.gitReviewPayload(workspaceId))
            method == "GET" && action == "branches" -> AidenDemoReply.json(fixture.gitBranchesPayload(workspaceId))
            method == "GET" && action == "push-capability" -> AidenDemoReply.json(fixture.gitPushCapabilityPayload(workspaceId))
            method == "GET" && action == "worktrees" -> AidenDemoReply.json(fixture.gitWorktreesPayload())
            method == "POST" && action == "diff" -> AidenDemoReply.json(fixture.gitDiffPayload(workspaceId, body?.stringValue("fileId")))
            method == "POST" && action == "compare" -> AidenDemoReply.json(fixture.gitComparePayload(body?.stringValue("baseRef"), workspaceId))
            method == "POST" && action == "comparison-diff" -> AidenDemoReply.json(
                fixture.gitComparisonDiffPayload(body?.stringValue("comparisonId"), body?.stringValue("fileId"))
            )
            method == "POST" && action == "commit" -> AidenDemoReply.json(
                fixture.gitMutationPayload("commit_01", "Committed 2 files on main.", extra = mapOf("commitId" to "4f9c2e1")),
                status = 202
            )
            method == "POST" && action == "push" -> AidenDemoReply.json(
                fixture.gitMutationPayload("push_02", "Pushed main to origin."),
                status = 202
            )
            method == "POST" && action == "checkout" -> AidenDemoReply.json(
                fixture.gitMutationPayload(
                    "checkout_01",
                    "Checked out ${body?.stringValue("branch") ?: "main"}.",
                    branch = body?.stringValue("branch") ?: "main"
                ),
                status = 202
            )
            method == "POST" && action == "branches" -> {
                val branch = body?.stringValue("name") ?: "feature/new"
                AidenDemoReply.json(
                    fixture.gitMutationPayload("branch_01", "Created and checked out $branch.", branch = branch),
                    status = 202
                )
            }
            method == "POST" && action == "worktrees" -> {
                val branch = body?.stringValue("branch") ?: "feature/new"
                AidenDemoReply.json(
                    fixture.gitMutationPayload(
                        "worktree_01",
                        "Created a managed worktree on $branch.",
                        branch = branch,
                        extra = mapOf("workspaceId" to AidenDemoIds.WORKSPACE_UPLOAD_RETRY)
                    ),
                    status = 202
                )
            }
            method == "DELETE" && action == "managed-worktree" -> AidenDemoReply.json(
                fixture.gitMutationPayload("delete_worktree_01", "Removed the managed worktree.", branch = null),
                status = 202
            )
            else -> fixture.notFound()
        }
    }

    private fun handleWorkspaceFiles(
        fixture: AidenDemoFixtures,
        workspaceId: String,
        method: String,
        rest: List<String>,
        request: Request,
        body: JsonObject?
    ): AidenDemoReply {
        if (fixture.workspacePayload(workspaceId) == null) return fixture.notFound()
        if (rest.isEmpty() && method == "GET") {
            return if (request.url.queryParameter("tree") == "1") {
                val page = fixture.workspaceFilesPage(
                    workspaceId,
                    request.url.queryParameter("directory"),
                    request.url.queryParameter("cursor")
                ) ?: return fixture.notFound()
                AidenDemoReply.json(page)
            } else {
                fixture.workspaceFilesFull(workspaceId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            }
        }
        if (rest == listOf("by-path") && method == "GET") {
            val path = request.url.queryParameter("path") ?: return fixture.invalidRequest("Missing path")
            return fixture.workspaceFileByPath(workspaceId, path)
        }
        if (rest.size == 1) {
            return when (method) {
                "GET" -> fixture.workspaceFileDocument(workspaceId, rest[0])
                "PUT" -> fixture.writeWorkspaceFile(workspaceId, rest[0], body)
                else -> methodNotAllowed(fixture)
            }
        }
        return fixture.notFound()
    }

    private fun handleBrowser(
        fixture: AidenDemoFixtures,
        method: String,
        segments: List<String>,
        request: Request,
        body: JsonObject?
    ): AidenDemoReply {
        return when {
            segments == listOf("workspace-browser", "roots") && method == "GET" -> AidenDemoReply.json(
                mapOf(
                    "roots" to listOf(
                        mapOf("id" to "root_projects", "label" to "Projects", "location" to "projects", "policyRevision" to "browse_1")
                    )
                )
            )
            segments == listOf("workspace-browser", "children") && method == "GET" -> AidenDemoReply.json(
                mapOf(
                    "rootId" to "root_projects",
                    "label" to "Projects",
                    "breadcrumbs" to listOf(mapOf("label" to "Projects", "location" to "projects")),
                    "entries" to listOf(
                        mapOf("id" to "browse_aiden", "name" to "aiden-agent", "location" to "projects/aiden-agent"),
                        mapOf("id" to "browse_notes", "name" to "notes", "location" to "projects/notes")
                    )
                )
            )
            segments == listOf("workspace-browser", "selections") && method == "POST" -> {
                val location = body?.stringValue("location") ?: "projects/aiden-agent"
                AidenDemoReply.json(
                    mapOf(
                        "selection" to "sel_demo_${fixture.spec.instanceId}",
                        "displayName" to location.substringAfterLast('/').replaceFirstChar { it.uppercase(Locale.US) },
                        "expiresAt" to AidenDemoJson.ts(fixture.now.plusSeconds(900))
                    ),
                    status = 201
                )
            }
            else -> fixture.notFound()
        }
    }

    // MARK: - Chats, prompts, streams

    private fun handleChats(
        fixture: AidenDemoFixtures,
        method: String,
        segments: List<String>,
        request: Request,
        body: JsonObject?,
        call: Call
    ): Any {
        if (segments == listOf("chats")) {
            return when (method) {
                "GET" -> AidenDemoReply.json(fixture.legacyChatsPayload(request.url.queryParameter("workspaceId")))
                "POST" -> fixture.createChat(body)
                else -> methodNotAllowed(fixture)
            }
        }
        if (segments.size < 2) return fixture.notFound()
        val chatId = segments[1]
        if (segments.size == 2) {
            return when (method) {
                "GET" -> fixture.chatPayload(chatId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
                "PATCH" -> fixture.demoRenameChat(chatId, request.header("If-Match"), body)
                "DELETE" -> fixture.deleteChat(chatId)
                else -> methodNotAllowed(fixture)
            }
        }
        val rest = segments.drop(2)
        return when {
            rest == listOf("read") && method == "POST" -> {
                fixture.markChatRead(chatId)
                AidenDemoReply.empty(204)
            }
            rest == listOf("triage") && method == "POST" -> fixture.triageReply(chatId, body)
            rest == listOf("messages") && method == "GET" -> {
                val limit = (request.url.queryParameter("limit")?.toIntOrNull() ?: 50).coerceIn(1, 200)
                val before = request.url.queryParameter("before")
                fixture.messagesWindowPayload(chatId, limit, before)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            }
            rest == listOf("tasks") && method == "GET" -> {
                if (fixture.chatPayload(chatId) == null) return fixture.notFound()
                AidenDemoReply.json(fixture.tasksPayload(chatId))
            }
            rest == listOf("agents") && method == "GET" -> {
                if (fixture.chatPayload(chatId) == null) return fixture.notFound()
                AidenDemoReply.json(fixture.agentsPayload(chatId, request.url.queryParameter("turnId")))
            }
            rest == listOf("skills") && method == "GET" -> AidenDemoReply.json(fixture.chatSkillsPayload())
            rest == listOf("turns") && method == "POST" -> fixture.startTurn(chatId, body)
            rest == listOf("fork") && method == "POST" -> fixture.forkChat(chatId, body)
            rest.size == 2 && rest[0] == "fork-summary" && method == "POST" -> fixture.forkSummaryAction(chatId, rest[1])
            rest == listOf("runs", "current", "events") && method == "GET" -> {
                val frames = fixture.demoCurrentRunEvents(chatId) ?: return fixture.notFound()
                return heldSse(sseFrames(frames))
            }
            rest == listOf("runs", "current", "prompt") && method == "GET" -> {
                return AidenDemoReply.json(fixture.demoCurrentRunPrompt(chatId))
            }
            rest == listOf("progress", "events") && method == "GET" -> {
                if (fixture.chatPayload(chatId) == null) return fixture.notFound()
                return heldSse(sseFrames(listOf(progressEvent(chatId, fixture.tasksPayload(chatId), fixture.now))))
            }
            rest.size == 3 && rest[0] == "visuals" && rest[2] == "document" && method == "GET" -> {
                val dark = request.url.queryParameter("scheme") == "dark"
                val html = fixture.visualDocument(chatId, rest[1], dark) ?: return fixture.notFound()
                return AidenDemoReply.html(html)
            }
            rest == listOf("read-aloud") && method == "GET" -> AidenDemoReply.json(fixture.readAloudStatusPayload(chatId))
            rest == listOf("read-aloud") && method == "POST" -> AidenDemoReply.json(
                mapOf(
                    "jobId" to "read_aloud_job_demo",
                    "chatId" to chatId,
                    "phase" to "generating",
                    "totalSegments" to 1,
                    "readySegments" to 0
                )
            )
            rest == listOf("read-aloud", "stop") && method == "POST" -> AidenDemoReply.json(mapOf("ok" to true))
            rest.size == 2 && rest[0] == "spending" && rest[1] == "allow-more" && method == "POST" ->
                AidenDemoReply.json(mapOf("spending" to JsonNull))
            rest == listOf("spending") && method == "GET" -> AidenDemoReply.json(mapOf("spending" to JsonNull))
            else -> fixture.notFound()
        }
    }

    private fun handleRuns(
        fixture: AidenDemoFixtures,
        method: String,
        segments: List<String>,
        request: Request,
        body: JsonObject?,
        call: Call
    ): Any {
        if (segments.size < 2) return fixture.notFound()
        val runId = segments[1]
        val rest = segments.drop(2)
        val chatIdForRun = fixture.demoPromptChatForRun(runId)
        if (rest == listOf("events") && method == "GET") {
            val chatId = chatIdForRun ?: return fixture.notFound()
            val frames = fixture.demoCurrentRunEvents(chatId) ?: return fixture.notFound()
            return heldSse(sseFrames(frames))
        }
        if (segments.size == 5 && rest[0] == "approvals" && rest[2] == "respond" && method == "POST") {
            return fixture.demoRespondRunApproval(runId, rest[1], body)
        }
        if (segments.size == 5 && rest[0] == "questions" && rest[2] == "respond" && method == "POST") {
            return fixture.demoRespondRunQuestion(runId, rest[1], body)
        }
        if (rest == listOf("cancel") && method == "POST") {
            val chatId = chatIdForRun ?: AidenDemoIds.CHAT_STUDIO_1
            return AidenDemoReply.json(
                AidenDemoJson.map(
                    "runId" to runId,
                    "chatId" to chatId,
                    "state" to "cancelled",
                    "cancelRequested" to true
                ),
                status = 202
            )
        }
        if (rest == listOf("approval") && method == "GET") {
            val chatId = chatIdForRun
            val approval = chatId?.let { fixture.demoCurrentRunEvents(it) }?.lastOrNull()?.let { frame ->
                val payload = frame["payload"] as? Map<*, *>
                if (frame["type"] == "approval_required") payload else null
            }
            return AidenDemoReply.json(mapOf("approval" to (approval ?: JsonNull)))
        }
        return fixture.notFound()
    }

    private fun handleStreams(
        fixture: AidenDemoFixtures,
        method: String,
        segments: List<String>,
        request: Request,
        body: JsonObject?,
        call: Call
    ): Any {
        if (segments.size < 2) return fixture.notFound()
        val streamId = segments[1]
        val rest = segments.drop(2)
        return when {
            rest.isEmpty() && method == "GET" ->
                fixture.streamStatusPayload(streamId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("events") && method == "GET" -> {
                val frames = fixture.streamEventsPayload(streamId) ?: return fixture.notFound()
                return AidenDemoReply(
                    status = 200,
                    body = sseFrames(frames),
                    contentType = "text/event-stream; charset=utf-8"
                )
            }
            rest == listOf("approval") && method == "GET" ->
                fixture.streamApprovalPayload(streamId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("question") && method == "GET" ->
                fixture.streamQuestionPayload(streamId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("cancel") && method == "POST" -> {
                val status = fixture.streamStatusPayload(streamId)?.toMutableMap() ?: return fixture.notFound()
                status["state"] = "cancelled"
                AidenDemoReply.json(status, status = 202)
            }
            rest == listOf("inputs") && method == "POST" -> {
                val turn = fixture.turnsByStream[streamId] ?: return fixture.notFound()
                AidenDemoReply.json(
                    mapOf(
                        "streamId" to streamId,
                        "chatId" to turn.chatId,
                        "turnId" to turn.turnId,
                        "mode" to (body?.stringValue("mode") ?: "queue"),
                        "status" to "admitted",
                        "queue" to "follow-up",
                        "committed" to true
                    )
                )
            }
            else -> fixture.notFound()
        }
    }

    private fun handleGenericApproval(fixture: AidenDemoFixtures, method: String, segments: List<String>, body: JsonObject?): AidenDemoReply {
        if (segments == listOf("approvals", "mode")) {
            return when (method) {
                "GET", "PUT" -> AidenDemoReply.json(fixture.approvalModePayload())
                else -> methodNotAllowed(fixture)
            }
        }
        if (segments == listOf("approvals", "rules") && method == "GET") {
            return AidenDemoReply.json(fixture.approvalRulesPayload())
        }
        if (segments == listOf("approvals", "rules", "picker") && method == "GET") {
            return AidenDemoReply.json(fixture.approvalRulePickerPayload())
        }
        if (segments in listOf(
                listOf("approvals", "rules"),
                listOf("approvals", "rules", "change"),
                listOf("approvals", "rules", "remove")
            ) && method == "POST"
        ) {
            return AidenDemoReply.json(fixture.approvalRulesPayload())
        }
        if (segments.size == 3 && segments[0] == "approvals" && segments[2] == "respond" && method == "POST") {
            val waitId = segments[1]
            val isBotApproval = waitId == AidenDemoIds.BOT_APPROVAL_WAIT_ID ||
                fixture.bots.values.any { it.approval?.get("waitId") == waitId }
            return if (isBotApproval) {
                fixture.respondBotApproval(waitId, body)
            } else {
                AidenDemoReply.json(fixture.respondApproval(waitId, body))
            }
        }
        return fixture.notFound()
    }

    private fun handleGenericQuestion(fixture: AidenDemoFixtures, method: String, segments: List<String>, body: JsonObject?): AidenDemoReply {
        if (segments.size == 3 && segments[0] == "questions" && segments[2] == "respond" && method == "POST") {
            if (body == null) return fixture.invalidRequest("Missing answer")
            return AidenDemoReply.json(
                mapOf(
                    "promptId" to segments[1],
                    "resolvedAt" to AidenDemoJson.ts(fixture.now)
                )
            )
        }
        return fixture.notFound()
    }

    // MARK: - Bots

    private fun handleBots(
        fixture: AidenDemoFixtures,
        method: String,
        segments: List<String>,
        request: Request,
        body: JsonObject?,
        rawBody: ByteArray,
        call: Call
    ): Any {
        if (segments == listOf("bots")) {
            return when (method) {
                "GET" -> AidenDemoReply.json(fixture.botListPayload())
                "POST" -> createBotReply(fixture, body)
                else -> methodNotAllowed(fixture)
            }
        }
        if (segments == listOf("bots", "routine-notifications") && method == "GET") {
            val since = request.url.queryParameter("since")?.let { raw ->
                runCatching { Instant.parse(raw).toEpochMilli() }.getOrNull() ?: raw.toLongOrNull()
            }
            return AidenDemoReply.json(fixture.routineNotificationsPayload(since))
        }
        if (segments == listOf("bots", "from-preset") && method == "POST") {
            return fixture.createBotFromPreset(body)
        }
        if (segments == listOf("bots", "messaging") && method == "PUT") {
            return AidenDemoReply.json(mapOf("enabled" to (body?.booleanValue("enabled") ?: true)))
        }
        if (segments.size == 2) {
            val botId = segments[1]
            return when (method) {
                "GET" -> fixture.botPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
                "PATCH" -> fixture.updateBotIdentity(botId, body) ?: fixture.notFound()
                "DELETE" -> if (fixture.bots.remove(botId) != null) AidenDemoReply.empty(204) else AidenDemoReply.empty(204)
                else -> methodNotAllowed(fixture)
            }
        }
        val botId = segments[1]
        val rest = segments.drop(2)
        return when {
            rest == listOf("session") && method == "GET" ->
                fixture.botSessionPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("session", "events") && method == "GET" -> {
                val session = fixture.botSessionPayload(botId) ?: return fixture.notFound()
                var lastSnapshot = AidenDemoJson.text(session)
                val initialFrame = botSnapshotFrame(botId, session)
                return heldSse(initialFrame) {
                    synchronized(fixture) {
                        val current = fixture.botSessionPayload(botId)
                        if (current == null) {
                            ""
                        } else {
                            val text = AidenDemoJson.text(current)
                            if (text == lastSnapshot) {
                                ""
                            } else {
                                lastSnapshot = text
                                botSnapshotFrame(botId, current)
                            }
                        }
                    }
                }
            }
            rest == listOf("messages") && method == "POST" ->
                fixture.sendBotMessage(botId, body, request.header("Idempotency-Key"))
            rest == listOf("resume") && method == "POST" -> fixture.botSessionControl(botId, "resume")
            rest == listOf("stop") && method == "POST" -> fixture.botSessionControl(botId, "stop")
            rest == listOf("dismiss") && method == "POST" -> fixture.botSessionControl(botId, "dismiss")
            rest == listOf("pause") && method == "POST" -> fixture.botSessionControl(botId, "pause")
            rest == listOf("pause") && method == "DELETE" -> fixture.botSessionControl(botId, "resume")
            rest == listOf("routines") && method == "GET" ->
                fixture.botRoutinesPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("routines") && method == "POST" -> fixture.createBotRoutine(botId, body) ?: fixture.notFound()
            rest.size == 2 && rest[0] == "routines" && method == "PATCH" ->
                fixture.updateBotRoutine(botId, rest[1], body) ?: fixture.notFound()
            rest.size == 2 && rest[0] == "routines" && method == "DELETE" -> {
                if (fixture.deleteBotRoutine(botId, rest[1])) AidenDemoReply.empty(204) else fixture.notFound()
            }
            rest == listOf("memory") && method == "GET" ->
                fixture.botMemoryPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("memory", "edits") && method == "POST" ->
                fixture.editBotMemory(botId, body, request.header("Idempotency-Key"))
            rest == listOf("open-work") && method == "GET" ->
                fixture.botOpenWorkPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("open-work") && method == "POST" -> fixture.mutateBotOpenWork(botId, body)
            rest.size == 4 && rest[0] == "open-work" && rest[2] == "evidence" && method == "GET" ->
                fixture.botOpenWorkEvidence(botId, rest[1], rest[3])
            rest == listOf("watches") && method == "GET" ->
                fixture.botWatchesPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("watches") && method == "POST" -> fixture.saveBotWatch(botId, null, body)
            rest == listOf("watches", "sources") && method == "POST" -> AidenDemoReply.json(fixture.botWatchSourcesPayload())
            rest == listOf("watches", "test") && method == "POST" -> fixture.testBotWatch(botId, body)
            rest.size == 2 && rest[0] == "watches" && method == "PATCH" -> fixture.saveBotWatch(botId, rest[1], body)
            rest.size == 2 && rest[0] == "watches" && method == "DELETE" -> fixture.deleteBotWatch(botId, rest[1])
            rest.size == 3 && rest[0] == "watches" && rest[2] == "enabled" && method == "POST" ->
                fixture.setBotWatchEnabled(botId, rest[1], body)
            rest.size == 3 && rest[0] == "watches" && rest[2] == "run" && method == "POST" ->
                fixture.runBotWatch(botId, rest[1], body)
            rest == listOf("peers") && method == "GET" ->
                fixture.botPeersPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("peers") && method == "POST" -> fixture.mutateBotPeers(botId, body)
            rest == listOf("peers", "catalog") && method == "GET" ->
                fixture.botPeerCatalogPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("peer-exchanges") && method == "GET" ->
                fixture.botPeerExchangesPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest.size == 2 && rest[0] == "peer-exchanges" && method == "GET" ->
                fixture.botPeerExchangeDetail(botId, rest[1])
            rest.size == 3 && rest[0] == "peer-exchanges" && rest[2] == "stop" && method == "POST" ->
                fixture.stopBotPeerExchange(botId, rest[1], body)
            rest.size == 4 && rest[0] == "peer-exchanges" && rest[2] == "evidence" && method == "GET" ->
                fixture.botPeerEvidence(botId, rest[1], rest[3])
            rest == listOf("routine-models") && method == "GET" -> {
                val bot = fixture.bots[botId] ?: return fixture.notFound()
                AidenDemoReply.json(
                    mapOf(
                        "botId" to bot.id,
                        "routines" to bot.routines.map { routine ->
                            mapOf(
                                "id" to (routine["id"] as? String ?: "routine_demo"),
                                "name" to (routine["name"] as? String ?: "Routine"),
                                "kind" to "scheduled"
                            )
                        }
                    )
                )
            }
            rest == listOf("routine-resume-status") && method == "GET" ->
                AidenDemoReply.json(fixture.botRoutineResumeStatus())
            rest.size >= 2 && rest[0] == "routine-models" -> {
                val routineId = rest[1]
                when {
                    rest.size == 2 && method == "GET" ->
                        fixture.botRoutineModelSettings(botId, routineId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
                    rest.size == 2 && method == "POST" -> fixture.setBotRoutineModel(botId, routineId, body)
                    rest == listOf("routine-models", routineId, "catalog") && method == "GET" ->
                        AidenDemoReply.json(fixture.botRoutineModelCatalog())
                    rest == listOf("routine-models", routineId, "runs") && method == "GET" ->
                        AidenDemoReply.json(fixture.botRoutineModelRuns())
                    else -> fixture.notFound()
                }
            }
            rest == listOf("allowed") && method == "GET" ->
                fixture.botAllowedPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest.size == 3 && rest[0] == "allowed" && rest[2] == "remove" && method == "POST" ->
                fixture.removeBotAllowed(botId, rest[1])
            rest == listOf("chats") && method == "POST" ->
                fixture.botCreateChatPayload(botId)?.let { AidenDemoReply.json(it, status = 201) } ?: fixture.notFound()
            rest.size == 3 && rest[0] == "routine-proposals" && rest[2] == "respond" && method == "POST" ->
                fixture.respondRoutineProposal(botId, rest[1], body)
            rest == listOf("routine-suggestions") && method == "GET" ->
                AidenDemoReply.json(fixture.botRoutineSuggestionsPayload())
            rest.size == 3 && rest[0] == "questions" && rest[2] == "answer" && method == "POST" ->
                fixture.respondBotAnswerQuestion(botId, rest[1], body)
            rest.size == 3 && rest[0] == "handoffs" && rest[2] == "answer" && method == "POST" ->
                fixture.respondBotHandoff(botId, rest[1], body)
            rest.size == 3 && rest[0] == "handoffs" && rest[2] == "open-on-mac" && method == "POST" ->
                AidenDemoReply.json(mapOf("waitId" to rest[1], "opened" to true))
            rest.size == 3 && rest[0] == "plans" && rest[2] == "respond" && method == "POST" ->
                fixture.respondBotPlan(botId, rest[1], body)
            rest.size == 3 && rest[0] == "access-requests" && rest[2] == "answer" && method == "POST" ->
                AidenDemoReply.json(mapOf("answered" to true))
            rest.size == 3 && rest[0] == "issues" && rest[2] == "act" && method == "POST" ->
                AidenDemoReply.json(mapOf("result" to "done"))
            rest.size == 3 && rest[0] == "settings-changes" && rest[2] == "respond" && method == "POST" ->
                fixture.respondBotSettingsChange(botId, rest[1], body)
            rest.size == 3 && rest[0] == "skill-proposals" && rest[2] == "respond" && method == "POST" ->
                fixture.respondBotSkillProposal(botId, rest[1], body)
            rest.size == 3 && rest[0] == "lessons" && rest[2] == "respond" && method == "POST" ->
                fixture.respondBotLesson(botId, rest[1], body)
            rest.size == 3 && rest[0] == "lessons" && rest[2] == "remove" && method == "POST" ->
                fixture.removeBotLessonResponse(botId, rest[1])
            rest.size == 3 && rest[0] == "learning" && rest[2] == "undo" && method == "POST" ->
                AidenDemoReply.json(fixture.undoBotLearningResponse(rest[1]))
            rest == listOf("avatar") && method == "PUT" -> AidenDemoReply.json(
                mapOf(
                    "assetRevision" to "avatar_revision_1",
                    "mimeType" to "image/png",
                    "width" to 512,
                    "height" to 512,
                    "byteSize" to 1_024
                )
            )
            rest == listOf("avatar") && method == "DELETE" ->
                fixture.botPayload(botId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("attachments") && method == "POST" -> {
                val bot = fixture.bots[botId] ?: return fixture.notFound()
                uploadBotAttachment(fixture, bot, body, rawBody, request, attachmentCounter)
            }
            rest.size == 2 && rest[0] == "attachments" && method == "DELETE" -> {
                if (fixture.bots[botId] == null) return fixture.notFound()
                AidenDemoReply.empty(204)
            }
            rest == listOf("connection-requests") && method == "POST" -> {
                val pluginId = body?.stringValue("pluginId") ?: "gmail"
                AidenDemoReply.json(
                    mapOf(
                        "pluginId" to pluginId,
                        "name" to pluginId.replaceFirstChar { it.uppercase(Locale.US) },
                        "status" to "sent"
                    )
                )
            }
            else -> fixture.notFound()
        }
    }

    private fun uploadBotAttachment(
        fixture: AidenDemoFixtures,
        bot: AidenDemoBotState,
        body: JsonObject?,
        rawBody: ByteArray,
        request: Request,
        counter: java.util.concurrent.atomic.AtomicInteger
    ): AidenDemoReply {
        val kind: String
        val name: String
        val mimeType: String
        val size: Int
        if (body != null) {
            val declaredKind = body.stringValue("kind") ?: return fixture.invalidRequest("Missing attachment kind")
            name = body.stringValue("name")?.takeIf { it.isNotEmpty() }
                ?: return fixture.invalidRequest("Missing attachment name")
            mimeType = body.stringValue("mimeType")?.takeIf { it.isNotEmpty() }
                ?: return fixture.invalidRequest("Missing attachment mimeType")
            size = when (declaredKind) {
                "text" -> {
                    val text = body.stringValue("text") ?: return fixture.invalidRequest("Missing attachment text")
                    text.toByteArray(Charsets.UTF_8).size
                }
                "image" -> {
                    val data = body.stringValue("data") ?: return fixture.invalidRequest("Missing attachment data")
                    val bytes = runCatching { Base64.getDecoder().decode(data) }.getOrNull()
                        ?: return fixture.invalidRequest("Invalid attachment data")
                    bytes.size
                }
                else -> return fixture.invalidRequest("Unsupported attachment kind")
            }
            kind = declaredKind
        } else {
            val rawMime = request.body?.contentType()?.toString().orEmpty()
                .substringBefore(';').trim().lowercase(Locale.US)
            if (rawMime != "image/png" && rawMime != "image/jpeg") {
                return fixture.invalidRequest("Unsupported raw attachment type")
            }
            if (rawBody.isEmpty() || rawBody.size > 8 * 1024 * 1024) {
                return fixture.invalidRequest("Invalid raw attachment size")
            }
            name = request.header("Aiden-Attachment-Name")
                ?.let(::decodeAttachmentName)
                ?.takeIf { it.isNotEmpty() }
                ?: if (rawMime == "image/png") "Screenshot.png" else "Photo.jpg"
            mimeType = rawMime
            kind = "image"
            size = rawBody.size
        }
        if (name.length > 255 || name.any { it.code <= 0x1f || it.code == 0x7f || it == '/' || it == '\\' }) {
            return fixture.invalidRequest("Invalid attachment name")
        }
        if (mimeType.length > 120 || size > 8 * 1024 * 1024) {
            return fixture.invalidRequest("Invalid attachment metadata")
        }
        if (kind == "image" && mimeType != "image/png" && mimeType != "image/jpeg") {
            return fixture.invalidRequest("Invalid image mimeType")
        }
        val seed = "demo-attachment-${bot.id}-${counter.incrementAndGet()}-${fixture.now}-$name-$size"
        val id = "att_" + AidenDemoContent.base64Url(AidenDemoContent.sha256(seed))
        val expiryBase = if (Instant.now().isAfter(fixture.now)) Instant.now() else fixture.now
        return AidenDemoReply.json(
            AidenDemoJson.map(
                "id" to id,
                "name" to name,
                "mimeType" to mimeType,
                "kind" to kind,
                "size" to size,
                "expiresAt" to AidenDemoJson.ts(expiryBase.plusSeconds(3600))
            ),
            status = 201
        )
    }

    private fun decodeAttachmentName(encoded: String): String {
        val bytes = java.io.ByteArrayOutputStream()
        var index = 0
        while (index < encoded.length) {
            val char = encoded[index]
            if (char == '%' && index + 2 < encoded.length) {
                val value = encoded.substring(index + 1, index + 3).toIntOrNull(16)
                if (value != null) {
                    bytes.write(value)
                    index += 3
                    continue
                }
            }
            bytes.write(char.toString().toByteArray(Charsets.UTF_8))
            index += 1
        }
        return String(bytes.toByteArray(), Charsets.UTF_8)
    }

    private fun createBotReply(fixture: AidenDemoFixtures, body: JsonObject?): AidenDemoReply {
        val name = body?.stringValue("name")?.takeIf { it.isNotBlank() } ?: "New Bot"
        val id = "bot_" + name.lowercase(Locale.US).filter { it.isLetterOrDigit() }.ifEmpty { "new" }
        val avatar = body?.objectAt("avatar")?.objectAt("semantic")
        val shape = avatar?.stringValue("shape") ?: "orb"
        val color = avatar?.stringValue("color") ?: "sky"
        val bot = AidenDemoBotState(
            id = id,
            name = name,
            purpose = body?.stringValue("purpose") ?: "",
            instructions = body?.stringValue("instructions") ?: "Help me with my day.",
            shape = shape,
            color = color,
            health = "ready",
            sessionState = "idle",
            createdAt = fixture.now,
            updatedAt = fixture.now,
            isRunningBot = false,
            routineName = null,
            routinePreview = null,
            lastActiveAt = fixture.now,
            lastTurnEnd = null,
            isScout = false
        )
        bot.entries += AidenDemoJson.map(
            "type" to "message",
            "id" to "entry_1",
            "role" to "assistant",
            "text" to "Hi, I'm $name. What should we work on?",
            "createdAt" to AidenDemoJson.ts(fixture.now)
        )
        fixture.bots[id] = bot
        return AidenDemoReply.json(bot.detailPayload(fixture.scenario), status = 201)
    }

    private fun handleBotConversations(
        fixture: AidenDemoFixtures,
        method: String,
        segments: List<String>,
        request: Request,
        body: JsonObject?
    ): AidenDemoReply {
        if (segments == listOf("bot-conversations") && method == "GET") {
            return AidenDemoReply.json(
                fixture.botConversationsPayload(
                    request.url.queryParameter("query"),
                    request.url.queryParameter("botId")
                )
            )
        }
        if (segments.size >= 3 && segments[0] == "bot-conversations" && segments[2] == "files") {
            val chatId = segments[1]
            if (segments.size == 3 && method == "GET") {
                val workspaceId = fixture.chatPayload(chatId)?.get("workspaceId") as? String ?: AidenDemoIds.WORKSPACE_APP
                return fixture.workspaceFilesFull(workspaceId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            }
            if (segments.size == 4 && method == "GET") {
                val workspaceId = fixture.chatPayload(chatId)?.get("workspaceId") as? String ?: AidenDemoIds.WORKSPACE_APP
                return fixture.workspaceFileDocument(workspaceId, segments[3])
            }
        }
        return fixture.notFound()
    }

    // MARK: - Schedules, speech and live voice

    private fun handleScheduled(
        fixture: AidenDemoFixtures,
        method: String,
        segments: List<String>,
        request: Request,
        body: JsonObject?
    ): AidenDemoReply {
        if (segments == listOf("scheduled-tasks")) {
            return when (method) {
                "GET" -> AidenDemoReply.json(fixture.scheduledTasksPayload())
                "POST" -> fixture.scheduledCreate(body, request.header("Idempotency-Key"))
                else -> methodNotAllowed(fixture)
            }
        }
        if (segments == listOf("scheduled-tasks", "settings")) {
            return when (method) {
                "GET" -> AidenDemoReply.json(fixture.scheduledSettingsPayload())
                "PATCH" -> AidenDemoReply.json(fixture.updateScheduledSettings(body))
                else -> methodNotAllowed(fixture)
            }
        }
        if (segments == listOf("scheduled-tasks", "scripts") && method == "GET") {
            return AidenDemoReply.json(fixture.scheduledScriptsPayload())
        }
        if (segments == listOf("scheduled-tasks", "mcp-servers") && method == "GET") {
            return AidenDemoReply.json(fixture.scheduledMcpServersPayload())
        }
        if (segments == listOf("scheduled-tasks", "preview") && method == "POST") {
            return fixture.scheduledPreview(body)
        }
        if (segments == listOf("scheduled-tasks", "notifications") && method == "GET") {
            val since = request.url.queryParameter("since")?.toLongOrNull()
            return AidenDemoReply.json(fixture.scheduledNotificationsPayload(since))
        }
        if (segments.size < 2) return fixture.notFound()
        val taskId = segments[1]
        val rest = segments.drop(2)
        return when {
            rest.isEmpty() && method == "GET" ->
                fixture.scheduledTaskPayload(taskId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest.isEmpty() && method == "PATCH" ->
                fixture.scheduledUpdate(taskId, body) ?: fixture.notFound()
            rest.isEmpty() && method == "DELETE" -> fixture.scheduledDelete(taskId)
            rest == listOf("runs") && method == "GET" ->
                fixture.scheduledRunsPayload(taskId)?.let { AidenDemoReply.json(it) } ?: fixture.notFound()
            rest == listOf("pause") && method == "POST" ->
                fixture.scheduledTaskAction(taskId, "pause") ?: fixture.notFound()
            rest == listOf("resume") && method == "POST" ->
                fixture.scheduledTaskAction(taskId, "resume") ?: fixture.notFound()
            rest == listOf("run") && method == "POST" ->
                fixture.scheduledRunNow(taskId)?.let { AidenDemoReply.json(it, status = 202) } ?: fixture.notFound()
            else -> fixture.notFound()
        }
    }

    private fun handleSpeech(fixture: AidenDemoFixtures, method: String, segments: List<String>, body: JsonObject?): AidenDemoReply {
        if (segments == listOf("speech")) {
            if (method == "PATCH") {
                body?.stringValue("modelId")?.let { fixture.selectedSpeechModelId = it }
            }
            return AidenDemoReply.json(fixture.speechStatusPayload())
        }
        if (segments == listOf("speech", "transcriptions") && method == "POST") {
            val modelId = body?.stringValue("modelId") ?: fixture.selectedSpeechModelId
            return AidenDemoReply.json(
                mapOf(
                    "text" to "Plan my week, please.",
                    "modelId" to modelId
                )
            )
        }
        if (segments.size == 4 && segments[0] == "speech" && segments[1] == "models" && segments[3] == "download") {
            return AidenDemoReply.json(fixture.speechStatusPayload(), status = if (method == "POST") 202 else 200)
        }
        return fixture.notFound()
    }

    private fun handleLiveVoice(
        fixture: AidenDemoFixtures,
        method: String,
        segments: List<String>,
        request: Request,
        rawBody: ByteArray,
        call: Call
    ): Any {
        if (!fixture.capabilities.contains("live:voice")) return fixture.notFound()
        if (segments == listOf("live") && method == "GET") {
            return AidenDemoReply.json(fixture.liveVoiceStatusPayload())
        }
        if (segments == listOf("live", "sessions") && method == "POST") {
            fixture.liveVoiceStarted = true
            return AidenDemoReply.json(fixture.liveVoiceStartPayload(), status = 201)
        }
        if (segments.size >= 3 && segments[0] == "live" && segments[1] == "sessions") {
            val sessionId = segments[2]
            if (sessionId != AidenDemoIds.LIVE_VOICE_SESSION_ID) return fixture.notFound()
            val rest = segments.drop(3)
            if (rest == listOf("audio") && method == "POST") {
                if (rawBody.isEmpty() || rawBody.size % 1_280 != 0 || rawBody.size > 12_800) {
                    return fixture.invalidRequest("Audio must be whole 40 ms PCM chunks.")
                }
                return AidenDemoReply.empty(204)
            }
            if (rest == listOf("frames") && method == "POST") {
                if (rawBody.isEmpty() || rawBody.size > 1_000_000) return fixture.invalidRequest("Invalid camera frame.")
                return AidenDemoReply.empty(204)
            }
            if (rest == listOf("events") && method == "GET") {
                val audio = Base64.getEncoder().encodeToString(ByteArray(2_000) { 0 })
                val events = listOf(
                    mapOf("type" to "ready"),
                    mapOf(
                        "type" to "caption", "line" to 1, "role" to "user",
                        "text" to "Why are phones timing out?", "final" to true
                    ),
                    mapOf(
                        "type" to "caption", "line" to 2, "role" to "model",
                        "text" to "Discovery can take 8 seconds, so a 10-second limit is too tight. Want me to raise it to 30?",
                        "final" to true
                    ),
                    mapOf("type" to "audio", "data" to audio),
                    mapOf("type" to "turn_complete")
                )
                val body = events.joinToString("") { event ->
                    "data: ${AidenDemoJson.text(event)}\n\n"
                }
                return heldSse(body)
            }
            if (rest.isEmpty() && method == "DELETE") return AidenDemoReply.empty(204)
        }
        return fixture.notFound()
    }

    // MARK: - SSE and response helpers

    private fun heldSse(initial: String, poll: (() -> String)? = null): DemoHeldSse = DemoHeldSse(initial, poll)

    private fun botSnapshotFrame(botId: String, session: Map<String, Any?>): String {
        val epoch = session["epoch"] as? String ?: "epoch_demo_01"
        val seq = (session["seq"] as? Number)?.toLong() ?: 0L
        val frame = mapOf(
            "protocolVersion" to 1,
            "botId" to botId,
            "epoch" to epoch,
            "seq" to seq,
            "type" to "snapshot",
            "payload" to mapOf("session" to session)
        )
        return "data: ${AidenDemoJson.text(frame)}\n\n"
    }

    private fun sseFrames(frames: List<Map<String, Any?>>): String = buildString {
        for (frame in frames) {
            val sequence = (frame["sequence"] as? Number)?.toInt()
            val type = frame["type"] as? String ?: ""
            if (sequence != null) append("id: ").append(sequence).append('\n')
            if (type.isNotEmpty()) append("event: ").append(type).append('\n')
            append("data: ").append(AidenDemoJson.text(frame)).append("\n\n")
        }
    }

    private fun progressEvent(chatId: String, taskProgress: Map<String, Any?>, now: Instant): Map<String, Any?> = mapOf(
        "protocolVersion" to 1,
        "streamId" to chatId,
        "sequence" to 1,
        "timestamp" to AidenDemoJson.ts(now),
        "type" to "task_update",
        "terminal" to false,
        "payload" to taskProgress
    )

    private fun sseReadyOnly(): String = "data: {\"protocolVersion\":1,\"type\":\"ready\"}\n\n"

    private fun holdingSseResponse(request: Request, reply: DemoHeldSse, call: Call): Response {
        val body = HoldingSseBody(reply.initial.toByteArray(Charsets.UTF_8), call, reply.poll)
        return Response.Builder()
            .request(request)
            .protocol(Protocol.HTTP_1_1)
            .code(200)
            .message("OK")
            .header("Cache-Control", "no-store")
            .header("Content-Type", "text/event-stream; charset=utf-8")
            .body(body)
            .build()
    }

    private fun buildResponse(request: Request, reply: AidenDemoReply): Response {
        val mediaType = reply.contentType.takeIf { it.isNotEmpty() }?.toMediaTypeOrNull()
        val bodyBytes = reply.body.toByteArray(Charsets.UTF_8)
        val builder = Response.Builder()
            .request(request)
            .protocol(Protocol.HTTP_1_1)
            .code(reply.status)
            .message(statusMessage(reply.status))
            .header("Cache-Control", "no-store")
        for ((key, value) in reply.headers) builder.header(key, value)
        if (reply.status == 204) {
            builder.body(ByteArray(0).toResponseBody(null))
        } else {
            if (mediaType != null) builder.header("Content-Type", reply.contentType)
            builder.body(bodyBytes.toResponseBody(mediaType))
        }
        return builder.build()
    }

    private fun statusMessage(status: Int): String = when (status) {
        200 -> "OK"
        201 -> "Created"
        202 -> "Accepted"
        204 -> "No Content"
        400 -> "Bad Request"
        404 -> "Not Found"
        409 -> "Conflict"
        422 -> "Unprocessable Entity"
        else -> "Response"
    }

    private fun methodNotAllowed(fixture: AidenDemoFixtures): AidenDemoReply =
        AidenDemoReply.json(
            fixture.errorEnvelope("invalid_request", "That method is not supported here.", "request_demo_method", false),
            status = 405
        )

    private fun readBody(request: Request): ByteArray {
        val body = request.body ?: return ByteArray(0)
        val buffer = Buffer()
        body.writeTo(buffer)
        return buffer.readByteArray()
    }

    private class HoldingSseBody(
        private val initial: ByteArray,
        private val call: Call,
        private val poll: (() -> String)?
    ) : ResponseBody() {
        @Volatile
        private var closed = false
        private var offset = 0

        override fun contentType() = "text/event-stream; charset=utf-8".toMediaType()

        override fun contentLength(): Long = -1L

        override fun source(): BufferedSource = object : Source {
            override fun read(sink: Buffer, byteCount: Long): Long {
                if (closed) return -1L
                if (offset < initial.size) {
                    val count = minOf(byteCount, (initial.size - offset).toLong()).toInt()
                    sink.write(initial, offset, count)
                    offset += count
                    return count.toLong()
                }
                while (!closed && !call.isCanceled()) {
                    val update = poll?.invoke().orEmpty()
                    if (update.isNotEmpty()) {
                        val bytes = update.toByteArray(Charsets.UTF_8)
                        sink.write(bytes)
                        return bytes.size.toLong()
                    }
                    try {
                        Thread.sleep(40L)
                    } catch (_: InterruptedException) {
                        Thread.currentThread().interrupt()
                        return -1L
                    }
                }
                return -1L
            }

            override fun timeout(): Timeout = Timeout.NONE

            override fun close() {
                closed = true
            }
        }.buffer()

        override fun close() {
            closed = true
        }
    }

}
