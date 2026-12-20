package sbtbiswas.AidenOnTheGo.protocol

import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.intOrNull
import sbtbiswas.AidenOnTheGo.models.AidenQuestionContractCodec
import sbtbiswas.AidenOnTheGo.models.AidenRemoteRunQuestion
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunApproval
import sbtbiswas.AidenOnTheGo.networking.AidenRunEventCodec
import java.time.Instant
import java.time.format.DateTimeFormatter

object AidenRemoteProtocol {
    const val VERSION = 1
    const val BASE_PATH = "/api/aiden/v1"
    const val MAX_IDENTIFIER_LENGTH = 128
    const val DEFAULT_CHAT_SUMMARY_PAGE_SIZE = 100
    const val MAX_CHAT_SUMMARY_PAGE_SIZE = 200
    const val MAX_CHAT_SUMMARY_CURSOR_LENGTH = 512
    const val CHAT_SUMMARIES_FEATURE = "chat-summaries-v1"
    const val SPEECH_REQUEST_GZIP_FEATURE = "speech-request-gzip-v1"
    val CHAT_SUMMARY_REVISION_PATTERN = Regex("^rev_[A-Za-z0-9_-]{43}$")
    val CHAT_SUMMARY_CURSOR_PATTERN = Regex("^cur_[A-Za-z0-9_-]{1,384}\\.[A-Za-z0-9_-]{43}$")
    const val MAX_BOT_IDENTIFIER_LENGTH = 160
    const val MAX_ENDPOINT_LENGTH = 2_048
    const val MAX_ENDPOINT_PORT = 65_535
    const val MAX_EVENT_TYPE_LENGTH = 80
    const val MAX_EVENT_PAYLOAD_PROPERTIES = 32
    const val MAX_EVENT_ENVELOPE_PROPERTIES = 16_384
    const val MAX_JSON_TOTAL_OBJECT_KEYS = 16_384
    const val MAX_TEXT_LENGTH = 200_000
    const val MAX_TOOL_NAME_LENGTH = 120
    const val MAX_TIMELINE_LABEL_LENGTH = 500
    const val MAX_APPROVAL_SUMMARY_LENGTH = 2_000
    const val MAX_ERROR_MESSAGE_LENGTH = 2_000
    const val MAX_JSON_BODY_BYTES = 1_048_576
    const val MAX_FILE_JSON_BODY_BYTES = 6 * 1_048_576
    const val MAX_SSE_FRAME_BYTES = MAX_JSON_BODY_BYTES
    const val MAX_PAIRING_PAYLOAD_BYTES = 4_096
    const val MAX_SAFE_INTEGER = 9_007_199_254_740_991L
    const val MAX_JSON_NESTING_DEPTH = 128
    const val CHAT_TASKS_FEATURE = "chat-tasks-v1"
    const val CHAT_AGENTS_FEATURE = "chat-agents-v1"
    const val CHAT_RUN_INPUT_FEATURE = "chat-run-input-v1"
    const val CHAT_QUESTION_PROMPTS_FEATURE = "chat-question-prompts-v1"
    const val CHAT_SKILLS_FEATURE = "chat-skills-v1"
    const val CHAT_AGENT_INTERRUPT_FEATURE = "chat-agent-interrupt-v1"
    const val CHAT_READ_STATE_FEATURE = "chat-read-state-v1"
    /** Phones since revision 50: `POST /chats/{chatId}/triage` (Pin, Done, Snooze). */
    const val CHAT_TRIAGE_FEATURE = "chat-triage-v1"
    const val CHAT_MESSAGES_WINDOW_FEATURE = "chat-messages-window-v1"
    const val CHAT_MESSAGES_WINDOW_METADATA_FEATURE = "chat-messages-window-metadata-v1"
    const val CHAT_FORK_FEATURE = "chat-fork-v1"
    const val CHAT_FORK_SUMMARY_FEATURE = "chat-fork-summary-v1"
    const val MAX_FORK_SUMMARY_FOCUS_LENGTH = 1_000
    const val MAX_FORK_PREFILL_ATTACHMENTS = 10
    /** Contract revision 24: phones may observe and control runs started on
     * the Mac or by the scheduler. */
    const val PHONE_RUN_CONTROL_FEATURE = "phone-run-control-v1"
    /** Contract revision 25: Bots rework. */
    const val BOT_DELETE_FEATURE = "bot-delete-v1"
    const val BOT_DURABLE_SESSION_FEATURE = "bot-durable-session-v1"
    const val BOT_ROUTINES_FEATURE = "bot-routines-v1"
    const val BOT_CONNECTION_REQUESTS_FEATURE = "bot-connection-requests-v1"
    const val BOT_PRESETS_FEATURE = "bot-presets-v1"

    /** Contract revision 26: phones may watch and tap simulators the Mac
     * shares, behind the negotiated `simulators:mobile` grant. */
    const val MOBILE_SIMULATORS_FEATURE = "mobile-simulators-v1"

    /** Contract revision 27: a Bot's memory routes. */
    const val BOT_MEMORY_FEATURE = "bot-memory-v1"
    /** Contract revision 27: routine proposal answers, routine suggestions and the routine notification feed. */
    const val BOT_PROACTIVE_FEATURE = "bot-proactive-v1"
    /** Contract revision 30: the status line, Steer and Queue, Queued bubbles and Chat activity. */
    const val BOT_ACTIVITY_FEATURE = "bot-activity-v1"
    /** Contract revision 28: assistant messages may carry inline `visuals`,
     * each shown through a snapshot image attachment the Mac stores. */
    const val CHAT_VISUALS_FEATURE = "chat-visuals-v1"
    /** Contract revision 32: assistant messages may carry native `appPanels`, read and
     * answered behind the `app-controls:read` and `app-controls:respond` grants. */
    const val CHAT_UI_PANELS_FEATURE = "chat-ui-panels-enabled-v1"
    /** Contract revision 35: `GET /chats/{chatId}/visuals/{visualId}/document`, the
     * self-contained page a phone opens full screen when a visual's snapshot is tapped. */
    const val CHAT_VISUAL_VIEWER_FEATURE = "chat-visual-viewer-v1"
    /** Contract revision 46: `GET /chats/{chatId}/recordings/{recordingId}`, the video a
     * completed `browser_recording_stop` step names, read with `chat:read`. */
    const val CHAT_BROWSER_RECORDINGS_FEATURE = "chat-browser-recordings-v1"
    /** Contract revision 47: a chat's or Bot's spending limit, and Allow more once it is reached. */
    const val SPENDING_LIMITS_FEATURE = "spending-limits-v1"
    const val MAX_QUESTION_COUNT = 4
    const val MIN_QUESTION_OPTIONS = 2
    const val MAX_QUESTION_OPTIONS = 5
    const val MAX_QUESTION_HEADER_LENGTH = 16
    const val MAX_QUESTION_OPTION_LABEL_LENGTH = 60
    const val MAX_QUESTION_LENGTH = 1_000
    const val MAX_QUESTION_OPTION_DESCRIPTION_LENGTH = 2_000
    const val MAX_QUESTION_CUSTOM_ANSWER_LENGTH = 4_000
    const val CHAT_PROGRESS_EPOCH_MAX_LENGTH = 64
    const val MAX_CHAT_PREVIOUS_TURNS = 16
    const val MAX_CHAT_TASKS = 256
    const val MAX_CHAT_AGENTS = 64
    const val MAX_CHAT_TASK_SUBJECT_LENGTH = 512
    const val MAX_CHAT_TASK_ACTIVE_FORM_LENGTH = 512
    const val MAX_CHAT_AGENT_DEPTH = 8
    const val MAX_CHAT_AGENT_LABEL_LENGTH = 120
    const val MAX_CHAT_AGENT_TASK_PREVIEW_LENGTH = 240
    const val MAX_CHAT_AGENT_ACTIVITY_LENGTH = 160
    const val MAX_CHAT_AGENT_MODEL_ID_LENGTH = 160
    const val MAX_CHAT_AGENT_ERROR_LENGTH = 240
    const val MAX_CHAT_AGENT_WARNINGS = 5
    const val MAX_CHAT_AGENT_WARNING_LENGTH = 240
    const val MAX_CHAT_AGENT_MILESTONES = 12
    const val MAX_CHAT_AGENT_NOTICES = 3
    const val MAX_CHAT_AGENT_WORKTREE_BRANCH_LENGTH = 120
    const val MAX_CHAT_AGENT_WORKTREE_CHANGED_FILES = 50
    const val MAX_CHAT_AGENT_WORKTREE_FILE_PATH_LENGTH = 240
    const val MAX_CHAT_AGENT_WORKTREE_STAT_LINE_LENGTH = 160

    val FORBIDDEN_WIRE_KEYS = setOf(
        "authorization", "credentialDigest", "providerFingerprint", "mcpServerBindings",
        "folderPath", "repositoryPath", "worktreePath", "worktreeGitDir",
        "ownershipToken", "worktreeDevice", "worktreeInode", "createdFromHead",
        "canonicalPath", "absolutePath", "scriptPath", "environment", "stdout", "stderr",
        "managedHomePath", "managedWorkspacePath", "workspacePath", "botHomePath",
        "systemPrompt", "skillContent", "skillContents", "skillPath", "skillPaths",
        "providerCredential", "mcpCredential", "connectionCredential",
        "authorizationHeader", "providerHeaders", "mcpHeaders", "connectionHeaders",
        "providerApiKey", "mcpApiKey", "connectionApiKey", "credentialMaterial",
        "assetFilename", "avatarAssetFilename", "temporaryAssetURL", "temporaryURL",
        "modelResponseAliases", "modelScope",
        "watchdogGuidance", "watchdogFindings", "watchdogDigest", "watchdogPrompt", "watchdogReason",
        "skipReason", "stageHandoff", "handoffText", "workflowHandoff",
        "replaySummary", "replayStructuredOutputJson", "definitionDigest",
        "worktreeHeadSha", "activeClaim", "sanitizedPayloadJson", "reusableAuthority"
    )

    fun isCanonicalAidenEndpoint(rawEndpoint: String): Boolean {
        if (rawEndpoint.toByteArray(Charsets.UTF_8).size > MAX_ENDPOINT_LENGTH ||
            !rawEndpoint.startsWith("https://") ||
            !rawEndpoint.endsWith(BASE_PATH)
        ) {
            return false
        }
        val authority = rawEndpoint.removePrefix("https://").removeSuffix(BASE_PATH)
        if (authority.isEmpty()) return false
        return isCanonicalAidenAuthority(authority)
    }

    private fun isCanonicalAidenAuthority(value: String): Boolean {
        if (!value.all { it.code in 0x21..0x7E && it.code != 0x7F }) return false

        val host: String
        val rawPort: String?
        if (value.startsWith("[")) {
            val closingBracket = value.indexOf("]")
            if (closingBracket <= 1) return false
            val hostContent = value.substring(1, closingBracket)
            val suffix = value.substring(closingBracket + 1)
            if (hostContent.contains("[") || suffix.contains("]")) return false
            host = hostContent
            if (suffix.isEmpty()) {
                rawPort = null
            } else {
                if (!suffix.startsWith(":")) return false
                rawPort = suffix.removePrefix(":")
            }
            if (!isCanonicalAidenIPv6(host)) return false
        } else {
            if (value.contains("[") || value.contains("]")) return false
            val colon = value.indexOf(":")
            if (colon != -1) {
                if (colon != value.lastIndexOf(":")) return false
                host = value.substring(0, colon)
                rawPort = value.substring(colon + 1)
            } else {
                host = value
                rawPort = null
            }
            if (!isCanonicalAidenDNSHost(host) && !isCanonicalAidenIPv4(host)) return false
        }

        return if (rawPort != null) isCanonicalAidenPort(rawPort) else true
    }

    private fun isCanonicalAidenPort(value: String): Boolean {
        if (value.isEmpty() || value.length > 5 || value.startsWith("0")) return false
        val port = value.toIntOrNull() ?: return false
        return port in 1..MAX_ENDPOINT_PORT
    }

    private fun isCanonicalAidenDNSHost(value: String): Boolean {
        if (value.isEmpty() || value.length > 253) return false
        val labels = value.split(".")
        if (labels.any { it.isEmpty() }) return false
        if (labels.all { label -> label.all { it.isDigit() } }) {
            return isCanonicalAidenIPv4(value)
        }
        if (labels.last().all { it.isDigit() }) return false
        return labels.all { isCanonicalAidenDNSLabel(it) }
    }

    private fun isCanonicalAidenDNSLabel(label: String): Boolean {
        if (label.isEmpty() || label.length > 63) return false
        val first = label.first()
        val last = label.last()
        if (!first.isLetterOrDigit() || !last.isLetterOrDigit()) return false
        return label.all { it.isLetterOrDigit() || it == '-' }
    }

    private fun isCanonicalAidenIPv4(value: String): Boolean {
        val parts = value.split(".")
        if (parts.size != 4) return false
        return parts.all { part ->
            if (part.isEmpty() || part.length > 3 || !part.all { it.isDigit() }) return false
            if (part.length > 1 && part.startsWith("0")) return false
            val num = part.toIntOrNull() ?: return false
            num in 0..255
        }
    }

    private fun parseAidenIPv6Side(value: String): Int? {
        if (value.isEmpty()) return 0
        val groups = value.split(":")
        if (groups.any { it.isEmpty() }) return null
        var count = 0
        for ((index, group) in groups.withIndex()) {
            if (group.contains(".")) {
                if (index != groups.size - 1 || !isCanonicalAidenIPv4(group)) return null
                count += 2
            } else {
                if (group.length !in 1..4 || !group.all { it.isDigit() || it in 'a'..'f' || it in 'A'..'F' }) {
                    return null
                }
                count += 1
            }
        }
        return count
    }

    private fun isCanonicalAidenIPv6(value: String): Boolean {
        if (value.isEmpty() || !value.all { it.isDigit() || it in 'a'..'f' || it in 'A'..'F' || it == '.' || it == ':' }) {
            return false
        }
        val sides = value.split("::")
        if (sides.size > 2) return false
        if (sides.size == 2) {
            if (sides[0].contains(".")) return false
            val left = parseAidenIPv6Side(sides[0]) ?: return false
            val right = parseAidenIPv6Side(sides[1]) ?: return false
            return left + right < 8
        }
        return parseAidenIPv6Side(value) == 8
    }
}

sealed class AidenBotPrivateResponseScope {
    data class Root(val root: String) : AidenBotPrivateResponseScope()
    object ChatProjection : AidenBotPrivateResponseScope()
    object ChatSummaryProjection : AidenBotPrivateResponseScope()
    /** A `GET /chats/{id}/messages` page: the chat message projection, Bot-classified by its revision-23 `botId`. */
    object MessagesWindowProjection : AidenBotPrivateResponseScope()
    /** Progress has its own strict DTO parser; this scope only applies the generic wire-key guard. */
    object ChatProgressProjection : AidenBotPrivateResponseScope()
    object SharedFixture : AidenBotPrivateResponseScope()
}

object AidenBotPrivateResponseValidator {
    private val normalizedPrivateKeys: Set<String> = run {
        val keys = mutableSetOf(
            "credential", "credentials", "secret", "secrets", "apikey", "token",
            "accesstoken", "refreshtoken", "header", "headers", "endpoint", "path",
            "prompt", "instructions", "openinggreeting", "argument", "arguments", "args",
            "toolargument", "toolarguments", "toolargs", "result", "results", "toolresult",
            "toolresults", "reasoning", "reasoningcontent"
        )
        keys.addAll(AidenRemoteProtocol.FORBIDDEN_WIRE_KEYS.map { normalize(it) })
        keys
    }

    private val fixtureBotRoots: Set<String> = setOf(
        "chat", "chatSummaries", "botSummary", "botList", "botDetail", "botAvatar", "botCreate",
        "botIdentity", "botConversation", "botConversations",
        "botConversationQuery", "botChatCreate", "botCapabilityCatalog", "botPolicy",
        "botPolicyUpdate", "botAvatarUpload", "botAvatarMetadata",
        "botSession", "botSessionNeedsModel", "botSessionEvents", "botSessionSend",
        "botSessionResume", "botSessionDismiss", "botRoutines", "botRoutineCreate",
        "botRoutineUpdate", "botConnectionRequest", "botPresets", "botPresetCreate",
        // Contract revision 27.
        "botMemory", "botMemoryEdit", "botRoutineProposalRespond", "botRoutineSuggestions",
        "botRoutineNotifications", "botSessionCards",
        // Contract revision 37.
        "botHandoffs",
        "botAccessRequests", "botPlans", "botAllowed",
        "botIssues", "botMessagingDetail", "botMessagingPatch", "botMessagingSettings", "botMessageNotification"
    )
    private val botSessionRoots = setOf("botSession", "botSessionNeedsModel", "botSessionEvents", "botSessionCards")
    private val privateChildBases = listOf("children", "subagents", "subagent", "child")
    private val privateSummaryProjectionKeys = setOf(
        "messages", "attachments", "htmlartifacts", "outcome", "timeline", "reasoning",
        "botid", "providerid", "modelid", "preview"
    )
    private val privateChildParts = listOf(
        "lifecycles", "histories", "snapshots", "messages", "controls", "projections",
        "generations", "workspaces", "milestones", "interrupted", "completed", "authority",
        "projection", "generation", "workspace", "terminal", "execution", "warnings", "finished",
        "updated", "started", "lifecycle", "history", "snapshot", "message", "counts", "states",
        "results", "reports", "subagents", "children", "milestone", "notices", "activities",
        "activity", "markdown", "context", "revision", "version", "latest", "timed", "failed",
        "parent", "retry", "models", "turns", "tools", "tokens", "items", "count", "state",
        "control", "result", "report", "subagent", "child", "notice", "warning", "preview",
        "model", "group", "label", "role", "depth", "text", "error", "total", "item", "turn",
        "tool", "token", "tasks", "runs", "task", "run", "chat", "at", "out", "of", "ids", "id"
    )

    private val json = kotlinx.serialization.json.Json { ignoreUnknownKeys = true }

    fun validate(jsonString: String, scope: AidenBotPrivateResponseScope) {
        val element = try {
            json.parseToJsonElement(jsonString)
        } catch (e: Exception) {
            throw AidenRemoteContractException.InvalidJson("Invalid JSON")
        }
        validate(element, scope)
    }

    fun validate(bytes: ByteArray, scope: AidenBotPrivateResponseScope) {
        validate(String(bytes, Charsets.UTF_8), scope)
    }

    fun validate(element: kotlinx.serialization.json.JsonElement, scope: AidenBotPrivateResponseScope) {
        when (scope) {
            is AidenBotPrivateResponseScope.Root -> {
                validateElement(element, root = scope.root, path = emptyList(), rejectPrivateChildFields = false)
            }
            is AidenBotPrivateResponseScope.ChatProjection -> {
                // Chat projections may contain additive public fields, but never
                // receive the Bot identity exceptions for instructions/greetings.
                validateElement(element, root = "chatProjection", path = emptyList(), rejectPrivateChildFields = false)
            }
            is AidenBotPrivateResponseScope.MessagesWindowProjection -> {
                // A window page carries the same message projection as a chat
                // read, so it is held to the same rules, including the Bot
                // classification its revision-23 metadata names.
                val botChat = (element as? kotlinx.serialization.json.JsonObject)?.containsKey("botId") == true
                validateElement(element, root = "chatProjection", path = emptyList(), rejectPrivateChildFields = false, regularChat = !botChat)
            }
            is AidenBotPrivateResponseScope.ChatSummaryProjection -> {
                rejectExplicitNullCursor(element)
                validateElement(element, root = "chatSummaryProjection", path = emptyList(), rejectPrivateChildFields = true)
            }
            is AidenBotPrivateResponseScope.ChatProgressProjection -> {
                // The progress codec enforces the exact DTO shape and bounded
                // public fields. Keep this validator focused on generic
                // credential/path aliases without treating safe counters such
                // as `tokens` as private child transcript data.
                validateElement(element, root = "chatProgressProjection", path = emptyList(), rejectPrivateChildFields = false)
            }
            is AidenBotPrivateResponseScope.SharedFixture -> {
                val obj = element as? kotlinx.serialization.json.JsonObject
                    ?: throw AidenRemoteContractException.InvalidJson("Expected JSON object for fixture")
                for (root in fixtureBotRoots) {
                    val botValue = obj[root]
                    if (botValue != null) {
                        val isSummaryPage = root == "chatSummaries"
                        if (isSummaryPage) rejectExplicitNullCursor(botValue)
                        validateElement(
                            botValue,
                            root = root,
                            path = emptyList(),
                            rejectPrivateChildFields = isSummaryPage
                        )
                    }
                }
            }
        }
    }

    private fun rejectExplicitNullCursor(element: kotlinx.serialization.json.JsonElement) {
        val obj = element as? kotlinx.serialization.json.JsonObject
            ?: throw AidenRemoteContractException.InvalidJson("Expected Chat Summary page object")
        if (obj.containsKey("nextCursor") && obj["nextCursor"] is kotlinx.serialization.json.JsonNull) {
            throw AidenRemoteContractException.InvalidJson("Chat Summary terminal page must omit nextCursor")
        }
    }

    private fun validateElement(
        element: kotlinx.serialization.json.JsonElement,
        root: String,
        path: List<String>,
        rejectPrivateChildFields: Boolean,
        regularChat: Boolean = false
    ) {
        when (element) {
            is kotlinx.serialization.json.JsonObject -> {
                val knownRegularChat = root == "chatProjection" &&
                    (path.isEmpty() || path == listOf("chats", "[]")) && element.containsKey("messages") &&
                    element.containsKey("id") && !element.containsKey("botId")
                val reasoningAllowed = regularChat || knownRegularChat
                for ((key, child) in element) {
                    if ((normalizedPrivateKeys.contains(normalize(key)) ||
                            (rejectPrivateChildFields &&
                                (isPrivateChildProjectionKey(key) || privateSummaryProjectionKeys.contains(normalize(key))))) &&
                        !isAllowedKnownIdentityKey(key, root, path, reasoningAllowed) &&
                        !isAllowedRoutinePrompt(key, root, path, element) &&
                        !isAllowedBotUxKey(key, root, path, element)
                    ) {
                        throw AidenRemoteContractException.UnsafePayloadField(key)
                    }
                    validateElement(child, root, path + key, rejectPrivateChildFields, reasoningAllowed)
                }
            }
            is kotlinx.serialization.json.JsonArray -> {
                for (child in element) {
                    validateElement(child, root, path + "[]", rejectPrivateChildFields, regularChat)
                }
            }
            else -> {}
        }
    }

    fun normalize(key: String): String {
        val sb = StringBuilder()
        var i = 0
        while (i < key.length) {
            val codePoint = key.codePointAt(i)
            i += Character.charCount(codePoint)
            when (codePoint) {
                0x2D, 0x2E, 0x5F,
                0x0009, 0x000A, 0x000B, 0x000C, 0x000D, 0x0020, 0x00A0, 0x1680,
                0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007,
                0x2008, 0x2009, 0x200A, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000, 0xFEFF -> {
                    // ignore
                }
                else -> {
                    sb.append(String(Character.toChars(codePoint)))
                }
            }
        }
        return sb.toString().lowercase(java.util.Locale.US)
    }

    private fun isPrivateChildProjectionKey(key: String): Boolean {
        val normalized = normalize(key)
        if (normalized.startsWith("subagentrun")) return true
        for (base in privateChildBases) {
            if (normalized == base) return true
            if (!normalized.startsWith(base)) continue
            val remainder = normalized.removePrefix(base)
            val reachable = mutableSetOf(0)
            for (offset in remainder.indices) {
                if (!reachable.contains(offset)) continue
                for (part in privateChildParts) {
                    if (remainder.startsWith(part, offset)) reachable.add(offset + part.length)
                }
            }
            if (reachable.contains(remainder.length)) return true
        }
        return false
    }

    /**
     * Revision 27: a routine proposal card and a routine suggestion carry the routine's own
     * `prompt` (what the person approves), never a model prompt. Only those two shapes get it.
     */
    private fun isAllowedRoutinePrompt(
        key: String,
        root: String,
        parentPath: List<String>,
        parent: kotlinx.serialization.json.JsonObject
    ): Boolean {
        if (key != "prompt") return false
        if (root == "botWatch") return parentPath.isEmpty()
        if (root == "botWatches") return parentPath == listOf("watches", "[]")
        if (root == "botRoutineSuggestions") return parentPath == listOf("suggestions", "[]")
        if (root !in botSessionRoots) return false
        val type = (parent["type"] as? kotlinx.serialization.json.JsonPrimitive)?.takeIf { it.isString }?.content
        if (type != "routine_proposal") return false
        return parentPath.lastOrNull() == "entry" || parentPath.takeLast(2) == listOf("entries", "[]")
    }

    /**
     * Revision 61: a held `settings_change` entry carries the Bot's proposed `instructions` (what
     * the person reviews before Apply); a Bot approval's typed `card` carries display
     * `arguments` (short key/value lines the Mac already redacted); and a template row on
     * `GET /bot-presets` carries its own `instructions` for the Adds section. Only those shapes.
     */
    private fun isAllowedBotUxKey(
        key: String,
        root: String,
        parentPath: List<String>,
        parent: kotlinx.serialization.json.JsonObject
    ): Boolean {
        if (key == "instructions" && root == "botPresets") return parentPath == listOf("presets", "[]")
        if (root !in botSessionRoots) return false
        if (key == "arguments") {
            return parentPath.lastOrNull() == "card" && parentPath.dropLast(1).lastOrNull() == "approval"
        }
        if (key != "instructions") return false
        val type = (parent["type"] as? kotlinx.serialization.json.JsonPrimitive)?.takeIf { it.isString }?.content
        if (type != "settings_change") return false
        return parentPath.lastOrNull() == "entry" || parentPath.takeLast(2) == listOf("entries", "[]")
    }

    private fun isAllowedKnownIdentityKey(
        key: String,
        root: String,
        parentPath: List<String>,
        regularChat: Boolean
    ): Boolean {
        // A waiting question's `header` is the card's short label, not an HTTP header.
        if (key == "header" && root in listOf("botSession", "botSessionNeedsModel", "botSessionEvents") &&
            parentPath.takeLast(3) == listOf("question", "questions", "[]")) return true
        if (key == "reasoning" && root in listOf("chat", "chatProjection") &&
            (parentPath == listOf("messages", "[]") ||
                parentPath == listOf("chats", "[]", "messages", "[]")) && regularChat) return true
        if (root == "botPeers" && key == "result" && parentPath in listOf(emptyList(),listOf("exchange"))) return true
        if (root == "botWatchTest" && key == "result" && parentPath.isEmpty()) return true
        // Open-work completion result is an owned pair of opaque numeric transcript IDs.
        if (key == "result" && root in listOf("botOpenWork", "botOpenWorkResult") &&
            parentPath in listOf(listOf("items", "[]", "completion"), listOf("snapshot", "items", "[]", "completion"))) return true
        // Revision 42: the issue act route's receipt is `{ result: ... }`, not a tool result.
        if (root == "botIssues" && key == "result") {
            return parentPath.isEmpty() ||
                (parentPath + key).joinToString(".") in listOf("act.response.result", "notOpen.result")
        }
        if (key != "instructions" && key != "openingGreeting") return false
        if (root == "botDetail" || root == "botMessagingDetail") {
            return parentPath.isEmpty()
        }
        // Revision 37: the hand-off fixture's paused Bot detail carries its own instructions.
        if (root == "botHandoffs") {
            return key == "instructions" && parentPath == listOf("pausedDetail")
        }
        if (root in listOf("botCreate", "botIdentity")) {
            return parentPath.size == 1 && (parentPath[0] == "request" || parentPath[0] == "response")
        }
        return false
    }
}

object InstantIso8601Serializer : KSerializer<Instant> {
    internal val millisecondFormat: DateTimeFormatter =
        DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'").withZone(java.time.ZoneOffset.UTC)

    override val descriptor: SerialDescriptor = PrimitiveSerialDescriptor("Instant", PrimitiveKind.STRING)

    override fun serialize(encoder: Encoder, value: Instant) {
        // The host writes millisecond UTC timestamps; keep the fraction so a round trip is exact.
        encoder.encodeString(InstantIso8601Serializer.millisecondFormat.format(value))
    }

    override fun deserialize(decoder: Decoder): Instant {
        val string = decoder.decodeString()
        return Instant.parse(string)
    }
}

@Serializable(with = AidenRemoteCapabilitySerializer::class)
data class AidenRemoteCapability(val rawValue: String) {
    companion object {
        val SERVER_READ = AidenRemoteCapability("server:read")
        val CHAT_READ = AidenRemoteCapability("chat:read")
        val CHAT_WRITE = AidenRemoteCapability("chat:write")
        val APPROVAL_RESPOND = AidenRemoteCapability("approval:respond")
        val WORKSPACE_READ = AidenRemoteCapability("workspace:read")
        val WORKSPACE_BROWSE = AidenRemoteCapability("workspace:browse")
        val WORKSPACE_MANAGE = AidenRemoteCapability("workspace:manage")
        val FILES_READ = AidenRemoteCapability("files:read")
        val FILES_WRITE = AidenRemoteCapability("files:write")
        val GIT_READ = AidenRemoteCapability("git:read")
        val GIT_WRITE = AidenRemoteCapability("git:write")
        val SCHEDULE_READ = AidenRemoteCapability("schedule:read")
        val SCHEDULE_WRITE = AidenRemoteCapability("schedule:write")
        val BOT_READ = AidenRemoteCapability("bot:read")
        val BOT_WRITE = AidenRemoteCapability("bot:write")
        val BOT_WATCHES = AidenRemoteCapability("bot:watches")
        val BOT_OPEN_WORK = AidenRemoteCapability("bot:open-work")
        val BOT_ROUTINE_MODELS = AidenRemoteCapability("bot:routine-models")
        val BOT_PEERS = AidenRemoteCapability("bot:peers")
        val TASKS_READ = AidenRemoteCapability("tasks:read")
        val AGENTS_READ = AidenRemoteCapability("agents:read")
        val QUESTIONS_RESPOND = AidenRemoteCapability("questions:respond")
        val APP_CONTROLS_READ = AidenRemoteCapability("app-controls:read")
        val APP_CONTROLS_RESPOND = AidenRemoteCapability("app-controls:respond")
        val SKILLS_INVOKE = AidenRemoteCapability("skills:invoke")
        /** Contract revision 24: phone-scoped observation of foreign runs. */
        val RUNS_OBSERVE = AidenRemoteCapability("runs:observe")
        /** Contract revision 24: Stop, approvals and questions on foreign runs. */
        val RUNS_CONTROL = AidenRemoteCapability("runs:control")
        /** Contract revision 26: watch, tap and shut down shared simulators. */
        val SIMULATORS_MOBILE = AidenRemoteCapability("simulators:mobile")
        /**
         * Contract revision 27: this phone renders the `memory_update` and `routine_proposal`
         * Bot session entries. It grants no authority.
         */
        val BOT_CARDS = AidenRemoteCapability("bot:cards")
        /**
         * Contract revision 30: this phone receives the activity and queued session frames and
         * Bot detail `chatActivity`. It grants no authority.
         */
        val BOT_MESSAGING = AidenRemoteCapability("bot:messaging")
        val BOT_ACTIVITY = AidenRemoteCapability("bot:activity")
        /**
         * Contract revision 37: this phone receives a Bot's hand-offs, the `paused` session
         * state, Bot `paused` flags and `bot_paused`, and may answer hand-offs and pause and
         * resume Bots. There is no `/server` feature token: the Mac offers it only in
         * `serverCapabilities`, and it is negotiated with the phone's other advertised opt-ins
         * (falling back to its own hand-off group when a host refuses a batch).
         */
        val BOT_HANDOFFS = AidenRemoteCapability("bot:handoffs")
        /** Revision 57: the allow list and repeated-approval offers, negotiated with other advertised opt-ins. */
        val BOT_ALLOWED = AidenRemoteCapability("bot:allowed")
        /** Revision 56: host-owned plan cards, negotiated with other advertised opt-ins. */
        val BOT_PLANS = AidenRemoteCapability("bot:plans")
        /** Revision 55: access cards and folder-access issues, negotiated with other advertised opt-ins. */
        val BOT_ACCESS_REQUESTS = AidenRemoteCapability("bot:access-requests")
        /**
         * Revision 61 (provisional): the typed approval `card` on stream, run and Bot approvals. A
         * holder may allow exactly what the card's buttons offer. Negotiated with other advertised opt-ins, never at pairing.
         */
        val APPROVAL_CARDS = AidenRemoteCapability("approval:cards")
        /** Revision 61: the Mac's approval mode and rules page (`/approvals/mode`, `/approvals/rules…`). */
        val APPROVALS_SETTINGS = AidenRemoteCapability("approvals:settings")
        /** Revision 61: held `update_bot` cards and their receipts (`settings_change` entries). */
        val BOT_SETTINGS_CHANGES = AidenRemoteCapability("bot:settings-changes")
        /** Revision 61: skill proposals, lessons and memory tidy-ups in a Bot's chat. */
        val BOT_SUGGESTIONS = AidenRemoteCapability("bot:suggestions")
        /** Revision 61: versioned Templates (`version`, `existingBotId`) and one-field create. */
        val BOT_TEMPLATES = AidenRemoteCapability("bot:templates")
        /** Revision 61: batched with the other opt-ins; per-group fallback keeps a refusal from costing the rest. */
        val BOT_UX = listOf(APPROVAL_CARDS, APPROVALS_SETTINGS, BOT_SETTINGS_CHANGES, BOT_SUGGESTIONS, BOT_TEMPLATES)
        /**
         * Revision 69: a typed shell card also carries the command's plain words
         * (`explanation`) and Aiden's own tags. The Mac sends them only beside [APPROVAL_CARDS].
         * Negotiated with the other advertised opt-ins, after the revision-61 opt-ins.
         */
        val APPROVAL_PLAIN_WORDS = AidenRemoteCapability("approval:plain-words")
        /**
         * Contract revision 40: a hand-off card that takes no note says so (`takesNote`). It
         * grants no authority. A Mac on an earlier revision refuses the name, so this phone asks
         * for it only from a Mac that offers it, alongside hand-offs.
         */
        val BOT_HANDOFF_NOTES = AidenRemoteCapability("bot:handoff-notes")
        /**
         * Contract revision 43: a step on the Bot's own browser or computer says so (`onMac`), and
         * this phone offers Finish on your computer for it. It grants no authority, and is asked for
         * like [BOT_HANDOFF_NOTES].
         */
        val BOT_HANDOFF_ON_MAC = AidenRemoteCapability("bot:handoff-on-mac")
        /**
         * Contract revision 39: this phone renders the structured `schedule` card
         * on scheduled-task approvals. It grants no authority: the Mac attaches the card only
         * when the device also holds `schedule:read`. There is no `/server` feature token: the
         * Mac offers it only in `serverCapabilities`, and it is negotiated with the phone's
         * other advertised opt-ins.
         */
        val SCHEDULE_CARDS = AidenRemoteCapability("schedule:cards")
        /**
         * Contract revision 45: this phone receives `shared_image` Bot session entries (an image
         * the Bot shared, without its bytes) and may read them from
         * `GET /bots/{botId}/session/images/{entryId}`. It grants no other authority. There is no
         * `/server` feature token: the Mac offers it only in `serverCapabilities`, and it is
         * negotiated with the phone's other advertised opt-ins.
         */
        val BOT_IMAGES = AidenRemoteCapability("bot:images")

        /**
         * Contract revision 42: this phone receives the Bot session `issues` list and frame, the
         * summary `issueCount` and issue items in the routine notification feed, and may answer a
         * card through `POST /bots/{botId}/issues/{issueId}/act` (which also needs `bot:write`).
         * It grants no authority. The Mac offers it only in `serverCapabilities`, and it is
         * negotiated with the phone's other advertised opt-ins.
         */
        val BOT_ISSUES = AidenRemoteCapability("bot:issues")

        /**
         * Contract revision 49: this phone may list a chat's background jobs on the Mac
         * (`GET /chats/{chatId}/jobs`, with `chat:read`) and stop one
         * (`POST /chats/{chatId}/jobs/{jobId}/stop`, with `chat:write`). It widens nothing a chat
         * grant does not already allow. The Mac offers it only in `serverCapabilities`, and it is
         * negotiated with the phone's other advertised opt-ins.
         */
        val CHAT_JOBS = AidenRemoteCapability("chat:jobs")

        /**
         * Contract revision 50: this phone may send a PNG or JPEG picture to the chat and Bot
         * upload routes as its own bytes instead of base64 inside JSON. It widens nothing an
         * upload grant does not already allow. The Mac offers it only in `serverCapabilities`,
         * and it is negotiated with the phone's other advertised opt-ins.
         */
        val ATTACHMENTS_RAW = AidenRemoteCapability("attachments:raw")

        /**
         * Contract revision 53: with `git:write`, this phone may move an empty Workspace chat into
         * a new worktree made from its first message (`POST /chats/{chatId}/worktree`, with
         * `chat:write`). The Mac offers it only in `serverCapabilities`, and it is negotiated with
         * the phone's other advertised opt-ins.
         */
        val CHAT_NEW_WORKTREE = AidenRemoteCapability("chat:new-worktree")

        /**
         * Revision 64: a turn the Mac refuses because the chat's folder is gone says why in
         * `details`, and the whole chat may be continued in a new chat in another workspace
         * (`POST /chats/{chatId}/fork` with `continueIn`, with `chat:write`). The Mac offers it
         * only in `serverCapabilities`, and it is negotiated with the phone's other advertised
         * opt-ins.
         */
        val CHAT_CONTINUE_IN_NEW_CHAT = AidenRemoteCapability("chat:continue-in-new-chat")

        /**
         * Revision 65: `/streams/{streamId}/events` `snapshot` payloads carry `reason`
         * (`gap` | `reset`), distinguishing retention gaps from provider resets. Negotiated with
         * the phone's other advertised opt-ins.
         */
        val STREAM_SNAPSHOT_REASONS = AidenRemoteCapability("stream:snapshot-reasons")

        /**
         * Revision 68: `GET /bots` summaries carry `needsYou: true` for a Bot waiting on the
         * person (an approval, a question, a hand-off or an open issue). It grants no authority.
         * A Mac on an earlier revision refuses the name, so phones negotiate it with other
         * advertised opt-ins and fall back per-group on refusal.
         */
        val BOT_NEEDS_YOU = AidenRemoteCapability("bot:needs-you")

        /**
         * Revision 70: a turn that asks to save its selection keeps its level as the chat's own,
         * with its provider and model, in the same write as the message. The Mac offers it only in
         * `serverCapabilities`. This phone accepts it in its canonical negotiable vocabulary but doesn't
         * request it yet: its turns don't carry the chat's own level, so saving them would move
         * the chat off the stop chosen on the computer. The slider in `GET /models` and a chat's
         * level are still read.
         */
        val CHAT_AGENT_SLIDER = AidenRemoteCapability("chat:agent-slider")

        /**
         * Revision 71: `GET /bots` summaries carry `lastActiveAt` and, when the last turn did not
         * finish cleanly, `lastTurnEnd`. It grants no authority. Negotiated with the phone's other
         * advertised opt-ins.
         */
        val BOT_LAST_ACTIVE = AidenRemoteCapability("bot:last-active")

        /**
         * Revision 71: `memory_update` session entries carry the saved `text`. It takes effect only
         * beside `bot:cards` and grants no authority. Negotiated with the phone's other advertised
         * opt-ins.
         */
        val BOT_MEMORY_TEXT = AidenRemoteCapability("bot:memory-text")

        /**
         * Revision 72: a phone holding it can ask the computer to hold a Live voice call with the
         * computer's own Google key (`/live`, `/live/sessions/...`). The Mac lists it in
         * `serverCapabilities` only for phones, and only while Live is wired. This phone accepts it in
         * its canonical negotiable vocabulary but decodes only the call shapes (no call screen
         * yet), and its request builder doesn't ask for it.
         */
        val LIVE_VOICE = AidenRemoteCapability("live:voice")

        /**
         * Revision 73: delegated agent roster entries carry sanitized, host-path-free `worktree`
         * metadata (`branch`, `disposition`, counts, relative `changedFiles`). Display-only,
         * pairs with `agents:read`, and is negotiated with the phone's other advertised opt-ins,
         * falling back per-group when an older host refuses a name.
         */
        val AGENTS_WORKTREES = AidenRemoteCapability("agents:worktrees")
        val AGENTS_BACKGROUND_V1 = AidenRemoteCapability("agents:background-v1")
        /** Revision 73: live delegated agent controls (`steer`, `retry`, `detach`, `discard-worktree`). */
        val AGENTS_CONTROL_V1 = AidenRemoteCapability("agents:control-v1")
        /** Revision 73: delegated agent pending questions & answers (`pendingQuestion`, `/questions/{questionId}/answer`). */
        val AGENTS_QUESTIONS_V1 = AidenRemoteCapability("agents:questions-v1")
        /** Revision 73: display-only verifying milestone and closed-enum `acceptanceStatus`. */
        val AGENTS_ACCEPTANCE_V1 = AidenRemoteCapability("agents:acceptance-v1")
        /** Revision 73: display-only sanitized custom agent slug (`agentName`). */
        val AGENTS_CUSTOM_V1 = AidenRemoteCapability("agents:custom-v1")
        /** Revision 73: display-only `modelLabel`, `effort`, and numeric `usage`. */
        val AGENTS_USAGE_V1 = AidenRemoteCapability("agents:usage-v1")
        /** Revision 73: display-only closed `watchdogStatus`. */
        val AGENTS_WATCHDOG_V1 = AidenRemoteCapability("agents:watchdog-v1")
        /** Revision 73: display-only closed `workflow` summary & workflow milestones. */
        val AGENTS_WORKFLOWS_V1 = AidenRemoteCapability("agents:workflows-v1")
        /** Revision 73: workflow resume route, `stage_reused` milestone, and `canResumeWorkflow`. */
        val AGENTS_WORKFLOW_RESUME_V1 = AidenRemoteCapability("agents:workflow-resume-v1")

        /**
         * Revision 74: phone-only lightweight invalidation hint stream (`GET /inbox/events`).
         * Advertised in `serverCapabilities` only for phones while inbox hints are wired, and
         * negotiable via `POST /device/capabilities`.
         */
        val INBOX_EVENTS = AidenRemoteCapability("inbox:events")

        /**
         * Revision 74: phone-only direct pending approval/question snapshot
         * (`GET /chats/{chatId}/runs/current/prompt`). Advertised in `serverCapabilities` only for
         * phones while host runs and chats are wired, and negotiable via `POST /device/capabilities`.
         */
        val RUNS_PROMPT_SNAPSHOT = AidenRemoteCapability("runs:prompt-snapshot")

        /** Revision 75: phone-only opt-in for host-owned 1-click App Proposals. */
        val APP_PROPOSALS_READ = AidenRemoteCapability("app-proposals:read")

        /**
         * Revision 76: phone-only encrypted mobile push alerts (`PUT`/`DELETE /device/push`,
         * `POST /device/push/test`). Advertised in `serverCapabilities` only for phones while push
         * registration is wired, and negotiable via `POST /device/capabilities`.
         */
        val PUSH_ALERTS = AidenRemoteCapability("push:alerts")

        val V1_KNOWN = listOf(
            SERVER_READ, CHAT_READ, CHAT_WRITE, APPROVAL_RESPOND,
            WORKSPACE_READ, WORKSPACE_BROWSE, WORKSPACE_MANAGE,
            FILES_READ, FILES_WRITE, GIT_READ, GIT_WRITE,
            SCHEDULE_READ, SCHEDULE_WRITE, BOT_READ, BOT_WRITE, TASKS_READ, AGENTS_READ,
            QUESTIONS_RESPOND, SKILLS_INVOKE, APP_CONTROLS_READ, APP_CONTROLS_RESPOND
        )

        val PROGRESS = listOf(TASKS_READ, AGENTS_READ, QUESTIONS_RESPOND, SKILLS_INVOKE, APP_CONTROLS_READ, APP_CONTROLS_RESPOND)

        /** The phone-scoped run subset. It is never granted at pairing; a
         * phone can only negotiate it behind `phone-run-control-v1`. */
        val PHONE_RUNS = listOf(RUNS_OBSERVE, RUNS_CONTROL)

        /** The phone simulator grant, negotiable only behind `mobile-simulators-v1`. */
        val PHONE_SIMULATORS = listOf(SIMULATORS_MOBILE)

        /** The Bot card rendering grant, negotiable behind `bot-memory-v1` or `bot-proactive-v1`. */
        val PHONE_BOT_CARDS = listOf(BOT_CARDS)

        /** Negotiable behind `bot-activity-v1`. */
        val PHONE_BOT_MESSAGING = listOf(BOT_MESSAGING)
        val PHONE_BOT_ACTIVITY = listOf(BOT_ACTIVITY)

        /** Negotiable when the Mac lists them in `serverCapabilities`, batched with other advertised opt-ins (hand-offs stay grouped in per-group fallback). */
        val PHONE_BOT_HANDOFFS = listOf(BOT_HANDOFFS, BOT_HANDOFF_NOTES, BOT_HANDOFF_ON_MAC)

        /** Revision 39: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_SCHEDULE_CARDS = listOf(SCHEDULE_CARDS)

        /** Revision 45: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_BOT_IMAGES = listOf(BOT_IMAGES)

        /** Revision 42: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_BOT_ISSUES = listOf(BOT_ISSUES)

        /** Revision 49: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_CHAT_JOBS = listOf(CHAT_JOBS)

        /** Revision 53: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_ATTACHMENTS_RAW = listOf(ATTACHMENTS_RAW)

        /** Revision 53: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_CHAT_NEW_WORKTREE = listOf(CHAT_NEW_WORKTREE)

        /** Revision 64: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_CHAT_CONTINUE_IN_NEW_CHAT = listOf(CHAT_CONTINUE_IN_NEW_CHAT)

        /** Revision 65: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_STREAM_SNAPSHOT_REASONS = listOf(STREAM_SNAPSHOT_REASONS)

        /** Revision 68: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_BOT_NEEDS_YOU = listOf(BOT_NEEDS_YOU)

        /** Revision 69: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_APPROVAL_PLAIN_WORDS = listOf(APPROVAL_PLAIN_WORDS)

        /** Revision 71: each negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_REVISION_71 = listOf(BOT_LAST_ACTIVE, BOT_MEMORY_TEXT)

        /** Revision 73: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_AGENTS_WORKTREES = listOf(AGENTS_WORKTREES)

        /** Revision 73: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_AGENTS_BACKGROUND_V1 = listOf(AGENTS_BACKGROUND_V1)

        /** Revision 73: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_AGENTS_CONTROL_V1 = listOf(AGENTS_CONTROL_V1)

        /** Revision 73: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_AGENTS_QUESTIONS_V1 = listOf(AGENTS_QUESTIONS_V1)

        /** Revision 73: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_AGENTS_ACCEPTANCE_V1 = listOf(AGENTS_ACCEPTANCE_V1)

        /** Revision 73: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_AGENTS_CUSTOM_V1 = listOf(AGENTS_CUSTOM_V1)

        /** Revision 73: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_AGENTS_USAGE_V1 = listOf(AGENTS_USAGE_V1)

        /** Revision 73: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_AGENTS_WATCHDOG_V1 = listOf(AGENTS_WATCHDOG_V1)

        /** Revision 73: negotiable when the Mac lists it in `serverCapabilities`, in the batched negotiation (with per-group fallback). */
        val PHONE_AGENTS_WORKFLOWS_V1 = listOf(AGENTS_WORKFLOWS_V1)

        /**
         * Revision 73: known but not asked for. The app has no Resume action yet, so it never
         * takes the grant that would let it resume a workflow.
         */
        val PHONE_AGENTS_WORKFLOW_RESUME_V1 = listOf(AGENTS_WORKFLOW_RESUME_V1)

        /** Revision 74: phone-only seamless sync opt-ins (`inbox:events`, `runs:prompt-snapshot`). */
        val PHONE_SEAMLESS_SYNC = listOf(INBOX_EVENTS, RUNS_PROMPT_SNAPSHOT)

        /** Revision 75: phone-only opt-in for host-owned 1-click App Proposals (`app-proposals:read`). */
        val PHONE_APP_PROPOSALS = listOf(APP_PROPOSALS_READ)

        /** Revision 76: phone-only encrypted mobile push alerts (`push:alerts`). */
        val PHONE_PUSH_ALERTS = listOf(PUSH_ALERTS)

        /**
         * Every grant `POST /device/capabilities` may add: the canonical phone
         * negotiable vocabulary shared with iOS and `contract.json`'s
         * `phoneNegotiableCapabilities` (membership pinned on both platforms).
         */
        val NEGOTIABLE = PROGRESS + PHONE_RUNS + PHONE_SIMULATORS + PHONE_BOT_CARDS + PHONE_BOT_ACTIVITY +
            PHONE_BOT_HANDOFFS + PHONE_SCHEDULE_CARDS + PHONE_BOT_IMAGES + PHONE_BOT_ISSUES + PHONE_CHAT_JOBS +
            PHONE_ATTACHMENTS_RAW + PHONE_CHAT_NEW_WORKTREE + PHONE_CHAT_CONTINUE_IN_NEW_CHAT +
            PHONE_STREAM_SNAPSHOT_REASONS + PHONE_BOT_NEEDS_YOU + PHONE_BOT_MESSAGING +
            listOf(BOT_WATCHES, BOT_OPEN_WORK, BOT_ROUTINE_MODELS, BOT_PEERS, BOT_ACCESS_REQUESTS, BOT_PLANS, BOT_ALLOWED) +
            BOT_UX + PHONE_APPROVAL_PLAIN_WORDS + PHONE_REVISION_71 + PHONE_AGENTS_WORKTREES + PHONE_AGENTS_BACKGROUND_V1 + PHONE_AGENTS_CONTROL_V1 + PHONE_AGENTS_QUESTIONS_V1 + PHONE_AGENTS_ACCEPTANCE_V1 + PHONE_AGENTS_CUSTOM_V1 + PHONE_AGENTS_USAGE_V1 + PHONE_AGENTS_WATCHDOG_V1 + PHONE_AGENTS_WORKFLOWS_V1 +
            PHONE_SEAMLESS_SYNC + listOf(CHAT_AGENT_SLIDER, LIVE_VOICE) + PHONE_APP_PROPOSALS + PHONE_PUSH_ALERTS

        /**
         * Canonical phone capabilities Android deliberately does not request:
         * `chat:agent-slider` and `live:voice` have no Android consumer yet,
         * `inbox:events` / `runs:prompt-snapshot` have decoders but no production
         * consumer, and `push:alerts` awaits Firebase/FCM registration wiring.
         * They stay in [NEGOTIABLE] so store validation and the shared
         * vocabulary match iOS, but the batched request builder skips them.
         */
        val ANDROID_REQUEST_EXCLUSIONS = setOf(CHAT_AGENT_SLIDER, LIVE_VOICE, INBOX_EVENTS, RUNS_PROMPT_SNAPSHOT, PUSH_ALERTS)

        /** Grants Android may ask for in `POST /device/capabilities`: [NEGOTIABLE] minus [ANDROID_REQUEST_EXCLUSIONS]. */
        val REQUESTABLE = NEGOTIABLE.filterNot { it in ANDROID_REQUEST_EXCLUSIONS }

        /** The pairing vocabulary plus the negotiable phone-scoped subsets. */
        val PHONE_KNOWN = V1_KNOWN + PHONE_RUNS + PHONE_SIMULATORS + PHONE_BOT_CARDS + PHONE_BOT_ACTIVITY +
            PHONE_BOT_HANDOFFS + PHONE_SCHEDULE_CARDS + PHONE_BOT_IMAGES + PHONE_BOT_ISSUES + PHONE_CHAT_JOBS +
            PHONE_ATTACHMENTS_RAW + PHONE_CHAT_NEW_WORKTREE + PHONE_CHAT_CONTINUE_IN_NEW_CHAT +
            PHONE_STREAM_SNAPSHOT_REASONS + PHONE_BOT_NEEDS_YOU + PHONE_BOT_MESSAGING +
            listOf(BOT_WATCHES, BOT_OPEN_WORK, BOT_ROUTINE_MODELS, BOT_PEERS, BOT_ACCESS_REQUESTS, BOT_PLANS, BOT_ALLOWED) +
            BOT_UX + PHONE_APPROVAL_PLAIN_WORDS + PHONE_REVISION_71 + PHONE_AGENTS_WORKTREES + PHONE_AGENTS_BACKGROUND_V1 + PHONE_AGENTS_CONTROL_V1 + PHONE_AGENTS_QUESTIONS_V1 + PHONE_AGENTS_ACCEPTANCE_V1 + PHONE_AGENTS_CUSTOM_V1 + PHONE_AGENTS_USAGE_V1 + PHONE_AGENTS_WATCHDOG_V1 + PHONE_AGENTS_WORKFLOWS_V1 + PHONE_AGENTS_WORKFLOW_RESUME_V1 + PHONE_SEAMLESS_SYNC + listOf(CHAT_AGENT_SLIDER, LIVE_VOICE) + PHONE_APP_PROPOSALS + PHONE_PUSH_ALERTS

        /**
         * Maximum serialized UTF-8 byte length for a single `POST /device/capabilities`
         * request body, leaving headroom below the server's 1,024-byte cap.
         */
        const val MAX_NEGOTIATION_BATCH_BYTES = 960

        /**
         * Splits [capabilities] into chunks whose serialized `{"accepts":[...]}` UTF-8
         * byte length does not exceed [maxBytes].
         */
        fun chunkForDeviceCapabilitiesRequest(
            capabilities: List<AidenRemoteCapability>,
            maxBytes: Int = MAX_NEGOTIATION_BATCH_BYTES
        ): List<List<AidenRemoteCapability>> {
            if (capabilities.isEmpty()) return emptyList()
            val baseOverhead = 14 // {"accepts":[]}
            val chunks = mutableListOf<List<AidenRemoteCapability>>()
            var current = mutableListOf<AidenRemoteCapability>()
            var currentBytes = baseOverhead
            for (cap in capabilities) {
                val rawBytes = cap.rawValue.toByteArray(Charsets.UTF_8).size
                val itemBytes = rawBytes + 2 + if (current.isEmpty()) 0 else 1
                if (current.isNotEmpty() && currentBytes + itemBytes > maxBytes) {
                    chunks.add(current)
                    current = mutableListOf(cap)
                    currentBytes = baseOverhead + rawBytes + 2
                } else {
                    current.add(cap)
                    currentBytes += itemBytes
                }
            }
            if (current.isNotEmpty()) {
                chunks.add(current)
            }
            return chunks
        }
    }
}

object AidenRemoteCapabilitySerializer : KSerializer<AidenRemoteCapability> {
    override val descriptor: SerialDescriptor = PrimitiveSerialDescriptor("AidenRemoteCapability", PrimitiveKind.STRING)
    override fun serialize(encoder: Encoder, value: AidenRemoteCapability) = encoder.encodeString(value.rawValue)
    override fun deserialize(decoder: Decoder): AidenRemoteCapability {
        val raw = decoder.decodeString()
        if (raw.isEmpty() || raw.length > AidenRemoteProtocol.MAX_EVENT_TYPE_LENGTH) {
            throw AidenRemoteContractException.UnsafePayloadField("capability")
        }
        return AidenRemoteCapability(raw)
    }
}

@Serializable(with = AidenRemoteErrorCodeSerializer::class)
data class AidenRemoteErrorCode(val rawValue: String) {
    companion object {
        val INVALID_REQUEST = AidenRemoteErrorCode("invalid_request")
        val PAYLOAD_TOO_LARGE = AidenRemoteErrorCode("payload_too_large")
        val RATE_LIMITED = AidenRemoteErrorCode("rate_limited")
        val AUTHENTICATION_REQUIRED = AidenRemoteErrorCode("authentication_required")
        val CREDENTIAL_REVOKED = AidenRemoteErrorCode("credential_revoked")
        val CAPABILITY_DENIED = AidenRemoteErrorCode("capability_denied")
        val PAIRING_CLOSED = AidenRemoteErrorCode("pairing_closed")
        val PAIRING_EXPIRED = AidenRemoteErrorCode("pairing_expired")
        val PAIRING_ALREADY_USED = AidenRemoteErrorCode("pairing_already_used")
        val SERVER_IDENTITY_CHANGED = AidenRemoteErrorCode("server_identity_changed")
        val NOT_FOUND = AidenRemoteErrorCode("not_found")
        val ALREADY_EXISTS = AidenRemoteErrorCode("already_exists")
        val REVISION_CONFLICT = AidenRemoteErrorCode("revision_conflict")
        val IDEMPOTENCY_CONFLICT = AidenRemoteErrorCode("idempotency_conflict")
        val IDEMPOTENCY_CAPACITY = AidenRemoteErrorCode("idempotency_capacity")
        val IDEMPOTENCY_IN_FLIGHT = AidenRemoteErrorCode("idempotency_in_flight")
        val BOT_ARCHIVED = AidenRemoteErrorCode("bot_archived")
        val WORKSPACE_UNAVAILABLE = AidenRemoteErrorCode("workspace_unavailable")
        val WORKSPACE_CHANGING = AidenRemoteErrorCode("workspace_changing")
        val PERMISSION_CONFIRMATION_REQUIRED = AidenRemoteErrorCode("permission_confirmation_required")
        val HANDLE_INVALID = AidenRemoteErrorCode("handle_invalid")
        val HANDLE_EXPIRED = AidenRemoteErrorCode("handle_expired")
        val HANDLE_WRONG_DEVICE = AidenRemoteErrorCode("handle_wrong_device")
        val ROOT_POLICY_CHANGED = AidenRemoteErrorCode("root_policy_changed")
        val FILESYSTEM_IDENTITY_CHANGED = AidenRemoteErrorCode("filesystem_identity_changed")
        val PATH_OUTSIDE_ROOT = AidenRemoteErrorCode("path_outside_root")
        val HANDLE_CAPACITY = AidenRemoteErrorCode("handle_capacity")
        val TURN_ALREADY_ACTIVE = AidenRemoteErrorCode("turn_already_active")
        val STREAM_GONE = AidenRemoteErrorCode("stream_gone")
        val RUN_GONE = AidenRemoteErrorCode("run_gone")
        val APPROVAL_ALREADY_RESOLVED = AidenRemoteErrorCode("approval_already_resolved")
        val APPROVAL_RESOLVED = AidenRemoteErrorCode("approval_resolved")
        val APPROVAL_EXPIRED = AidenRemoteErrorCode("approval_expired")
        val QUESTION_ALREADY_RESOLVED = AidenRemoteErrorCode("question_already_resolved")
        val QUESTION_EXPIRED = AidenRemoteErrorCode("question_expired")
        val SKILL_UNAVAILABLE = AidenRemoteErrorCode("skill_unavailable")
        val OPERATION_IN_PROGRESS = AidenRemoteErrorCode("operation_in_progress")
        val OPERATION_STALE = AidenRemoteErrorCode("operation_stale")
        val GIT_CAPABILITY_DENIED = AidenRemoteErrorCode("git_capability_denied")
        val SCHEDULE_DISABLED = AidenRemoteErrorCode("schedule_disabled")
        val SCHEDULE_RUN_IN_PROGRESS = AidenRemoteErrorCode("schedule_run_in_progress")
        val SERVER_INTERRUPTED = AidenRemoteErrorCode("server_interrupted")
        val INTERNAL_ERROR = AidenRemoteErrorCode("internal_error")
        /** Contract revision 27. */
        val MEMORY_ENTRY_NOT_FOUND = AidenRemoteErrorCode("memory_entry_not_found")
        val MEMORY_OVER_BUDGET = AidenRemoteErrorCode("memory_over_budget")
        val MEMORY_BLOCKED = AidenRemoteErrorCode("memory_blocked")
        val ROUTINE_PROPOSAL_NOT_FOUND = AidenRemoteErrorCode("routine_proposal_not_found")
        /** Contract revision 37: only `bot:handoffs` devices see these. */
        val BOT_PAUSED = AidenRemoteErrorCode("bot_paused")
        val PLAN_EXPIRED = AidenRemoteErrorCode("plan_expired")
        val ACCESS_REQUEST_EXPIRED = AidenRemoteErrorCode("access_request_expired")
        val HANDOFF_EXPIRED = AidenRemoteErrorCode("handoff_expired")
        /** Contract revision 75: mobile push alerts. */
        val PUSH_NOT_ENABLED = AidenRemoteErrorCode("push_not_enabled")

        val V1_KNOWN = setOf(
            INVALID_REQUEST, PAYLOAD_TOO_LARGE, RATE_LIMITED, AUTHENTICATION_REQUIRED,
            CREDENTIAL_REVOKED, CAPABILITY_DENIED, PAIRING_CLOSED, PAIRING_EXPIRED,
            PAIRING_ALREADY_USED, SERVER_IDENTITY_CHANGED, NOT_FOUND, ALREADY_EXISTS,
            REVISION_CONFLICT, IDEMPOTENCY_CONFLICT, IDEMPOTENCY_CAPACITY, IDEMPOTENCY_IN_FLIGHT,
            BOT_ARCHIVED, WORKSPACE_UNAVAILABLE, WORKSPACE_CHANGING, PERMISSION_CONFIRMATION_REQUIRED,
            HANDLE_INVALID, HANDLE_EXPIRED, HANDLE_WRONG_DEVICE, ROOT_POLICY_CHANGED,
            FILESYSTEM_IDENTITY_CHANGED, PATH_OUTSIDE_ROOT, HANDLE_CAPACITY, TURN_ALREADY_ACTIVE,
            STREAM_GONE, APPROVAL_ALREADY_RESOLVED, APPROVAL_EXPIRED, OPERATION_IN_PROGRESS,
            OPERATION_STALE, GIT_CAPABILITY_DENIED, SCHEDULE_DISABLED, SCHEDULE_RUN_IN_PROGRESS,
            SERVER_INTERRUPTED, INTERNAL_ERROR, QUESTION_ALREADY_RESOLVED, QUESTION_EXPIRED,
            SKILL_UNAVAILABLE, RUN_GONE, APPROVAL_RESOLVED,
            MEMORY_ENTRY_NOT_FOUND, MEMORY_OVER_BUDGET, MEMORY_BLOCKED, ROUTINE_PROPOSAL_NOT_FOUND,
            BOT_PAUSED, HANDOFF_EXPIRED, ACCESS_REQUEST_EXPIRED, PLAN_EXPIRED,
            PUSH_NOT_ENABLED
        )
    }
}

object AidenRemoteErrorCodeSerializer : KSerializer<AidenRemoteErrorCode> {
    override val descriptor: SerialDescriptor = PrimitiveSerialDescriptor("AidenRemoteErrorCode", PrimitiveKind.STRING)
    override fun serialize(encoder: Encoder, value: AidenRemoteErrorCode) = encoder.encodeString(value.rawValue)
    override fun deserialize(decoder: Decoder): AidenRemoteErrorCode {
        val raw = decoder.decodeString()
        val candidate = AidenRemoteErrorCode(raw)
        if (!AidenRemoteErrorCode.V1_KNOWN.contains(candidate)) {
            throw AidenRemoteContractException.UnknownErrorCode(raw)
        }
        return candidate
    }
}

@Serializable(with = AidenRemoteEventTypeSerializer::class)
data class AidenRemoteEventType(val rawValue: String) {
    val isTerminal: Boolean
        get() = this == DONE || this == ERROR || this == CANCELLED

    companion object {
        val SNAPSHOT = AidenRemoteEventType("snapshot")
        val STATUS = AidenRemoteEventType("status")
        val TEXT_DELTA = AidenRemoteEventType("text_delta")
        val REASONING_DELTA = AidenRemoteEventType("reasoning_delta")
        val TOOL_STARTED = AidenRemoteEventType("tool_started")
        val TOOL_FINISHED = AidenRemoteEventType("tool_finished")
        val TIMELINE = AidenRemoteEventType("timeline")
        val APPROVAL_REQUIRED = AidenRemoteEventType("approval_required")
        val TASK_UPDATE = AidenRemoteEventType("task_update")
        val AGENTS_UPDATE = AidenRemoteEventType("agents_update")
        val APP_CONTROLS_CHANGED = AidenRemoteEventType("app_controls_changed")
        val QUESTION_REQUIRED = AidenRemoteEventType("question_required")
        val DONE = AidenRemoteEventType("done")
        val ERROR = AidenRemoteEventType("error")
        val CANCELLED = AidenRemoteEventType("cancelled")
        val HEARTBEAT = AidenRemoteEventType("heartbeat")

        val V1_KNOWN = listOf(
            SNAPSHOT, STATUS, TEXT_DELTA, REASONING_DELTA,
            TOOL_STARTED, TOOL_FINISHED, TIMELINE, APPROVAL_REQUIRED,
            TASK_UPDATE, AGENTS_UPDATE, APP_CONTROLS_CHANGED, QUESTION_REQUIRED,
            DONE, ERROR, CANCELLED, HEARTBEAT
        )
    }
}

object AidenRemoteEventTypeSerializer : KSerializer<AidenRemoteEventType> {
    override val descriptor: SerialDescriptor = PrimitiveSerialDescriptor("AidenRemoteEventType", PrimitiveKind.STRING)
    override fun serialize(encoder: Encoder, value: AidenRemoteEventType) = encoder.encodeString(value.rawValue)
    override fun deserialize(decoder: Decoder): AidenRemoteEventType {
        val raw = decoder.decodeString()
        return AidenRemoteEventType(raw)
    }
}

/** Revision 73 (`inbox:events`): invalidation hint domains emitted on `GET /inbox/events`. */
enum class AidenInboxHintDomain(val wireName: String) {
    CHATS("chats"),
    BOTS("bots"),
    WORKSPACES("workspaces"),
    RUNS("runs"),
    MODELS("models"),
    SCHEDULES("schedules"),
    KEEP_AWAKE("keep_awake"),
    ROUTINE_FEED("routine_feed");

    companion object {
        fun fromWire(raw: String?): AidenInboxHintDomain? = entries.firstOrNull { it.wireName == raw }
    }
}

/** Revision 73 (`inbox:events`): one event frame on `GET /inbox/events`. */
sealed class AidenInboxHintEvent {
    object Ready : AidenInboxHintEvent()
    data class Hint(val domains: List<AidenInboxHintDomain>) : AidenInboxHintEvent()
}

/** Revision 73 (`runs:prompt-snapshot`): `GET /chats/{chatId}/runs/current/prompt` response. */
data class AidenCurrentRunPrompt(
    val protocolVersion: Int,
    val chatId: String,
    val runId: String?,
    val state: String?,
    val approvals: List<AidenRemoteRunApproval>,
    val questions: List<AidenRemoteRunQuestion>
)

/**
 * Revision 73 (`inbox:events`, `runs:prompt-snapshot`): strict JSON decoders for seamless
 * desktop ↔ mobile sync shapes matching `protocol/aiden-remote/v1/fixtures/contract.json`.
 */
object AidenSeamlessSyncWire {
    val VALID_RUN_STATES = setOf("working", "needs_approval", "needs_input", "done", "failed", "cancelled")
    private val PROMPT_KEYS = setOf("protocolVersion", "chatId", "runId", "state", "approvals", "questions")
    private val json = Json { ignoreUnknownKeys = false }

    private fun fail(message: String): Nothing = throw AidenRemoteContractException.ProtocolViolation(message)

    private fun parseObject(rawBytes: ByteArray, label: String): JsonObject {
        if (rawBytes.size > AidenRemoteProtocol.MAX_JSON_BODY_BYTES) {
            throw AidenRemoteContractException.PayloadTooLarge
        }
        AidenRawJsonDuplicateKeyScanner.validate(rawBytes)
        val parsed = try {
            json.parseToJsonElement(String(rawBytes, Charsets.UTF_8))
        } catch (_: Exception) {
            throw AidenRemoteContractException.InvalidJson("Invalid JSON in $label")
        }
        return parsed as? JsonObject ?: throw AidenRemoteContractException.InvalidJson("Expected $label object")
    }

    private fun JsonObject.assertOnlyKeys(allowed: Set<String>, label: String) {
        val unknown = keys.firstOrNull { it !in allowed }
        if (unknown != null) fail("$label contains unsupported field $unknown.")
    }

    private fun JsonObject.assertExactKeys(expected: Set<String>, label: String) {
        assertOnlyKeys(expected, label)
        val missing = expected.firstOrNull { !containsKey(it) }
        if (missing != null) fail("$label is missing required field $missing.")
    }

    private fun JsonElement?.boundedText(label: String, maxLength: Int = AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH): String {
        val primitive = this as? JsonPrimitive
        if (primitive == null || primitive is JsonNull || !primitive.isString) fail("$label must be text.")
        val value = primitive.content
        if (value.isEmpty() || value.codePointCount(0, value.length) > maxLength) {
            fail("$label must be non-empty text of at most $maxLength characters.")
        }
        return value
    }

    fun inboxHintEvent(rawBytes: ByteArray): AidenInboxHintEvent =
        inboxHintEvent(parseObject(rawBytes, "inbox hint event"))

    fun inboxHintEvent(body: JsonObject): AidenInboxHintEvent {
        val protocolVersion = (body["protocolVersion"] as? JsonPrimitive)?.takeIf { !it.isString }?.intOrNull
        if (protocolVersion != AidenRemoteProtocol.VERSION) {
            throw AidenRemoteContractException.InvalidProtocolVersion
        }
        val type = (body["type"] as? JsonPrimitive)?.takeIf { it.isString }?.content
        return when (type) {
            "ready" -> {
                body.assertExactKeys(setOf("protocolVersion", "type"), "Inbox hint ready event")
                AidenInboxHintEvent.Ready
            }
            "hint" -> {
                body.assertExactKeys(setOf("protocolVersion", "type", "domains"), "Inbox hint event")
                val rawDomains = body["domains"] as? JsonArray
                    ?: fail("Inbox hint event domains must be a list.")
                if (rawDomains.isEmpty() || rawDomains.size > AidenInboxHintDomain.entries.size) {
                    fail("Inbox hint event domains must be a non-empty bounded list.")
                }
                val seen = LinkedHashSet<AidenInboxHintDomain>()
                val domains = ArrayList<AidenInboxHintDomain>(rawDomains.size)
                for (entry in rawDomains) {
                    val raw = (entry as? JsonPrimitive)?.takeIf { it.isString }?.content
                    val domain = AidenInboxHintDomain.fromWire(raw)
                        ?: fail("Inbox hint domain is not recognised.")
                    if (!seen.add(domain)) fail("Inbox hint domain \"${domain.wireName}\" is duplicated.")
                    domains.add(domain)
                }
                AidenInboxHintEvent.Hint(domains)
            }
            else -> fail("Inbox hint event type is invalid.")
        }
    }

    fun currentRunPrompt(rawBytes: ByteArray): AidenCurrentRunPrompt =
        currentRunPrompt(parseObject(rawBytes, "current run prompt"))

    fun currentRunPrompt(body: JsonObject): AidenCurrentRunPrompt {
        body.assertExactKeys(PROMPT_KEYS, "Current run prompt snapshot")
        val protocolVersion = (body["protocolVersion"] as? JsonPrimitive)?.takeIf { !it.isString }?.intOrNull
        if (protocolVersion != AidenRemoteProtocol.VERSION) {
            throw AidenRemoteContractException.InvalidProtocolVersion
        }
        val chatId = body["chatId"].boundedText("Current run prompt chatId")
        val runIdElement = body["runId"]
        val runId = if (runIdElement is JsonNull) {
            null
        } else {
            runIdElement.boundedText("Current run prompt runId")
        }
        val stateElement = body["state"]
        val state = if (stateElement is JsonNull) {
            null
        } else {
            val rawState = (stateElement as? JsonPrimitive)?.takeIf { it.isString }?.content
            if (rawState == null || rawState !in VALID_RUN_STATES) {
                fail("Current run prompt state is invalid.")
            }
            rawState
        }
        if ((runId == null) != (state == null)) {
            fail("Current run prompt runId and state must both be null or both be present.")
        }
        val rawApprovals = body["approvals"] as? JsonArray
            ?: fail("Current run prompt approvals must be a list.")
        val approvals = rawApprovals.map { element ->
            val obj = element as? JsonObject
                ?: fail("Current run prompt approvals must contain objects.")
            AidenRunEventCodec.parseApproval(obj, "currentRunPrompt.approvals")
        }
        val rawQuestions = body["questions"] as? JsonArray
            ?: fail("Current run prompt questions must be a list.")
        val questions = rawQuestions.map { element ->
            AidenQuestionContractCodec.parseRunQuestion(element, "currentRunPrompt.questions")
        }
        if (runId == null && (approvals.isNotEmpty() || questions.isNotEmpty())) {
            fail("Current run prompt without an active run must carry no prompts.")
        }
        return AidenCurrentRunPrompt(
            protocolVersion = protocolVersion,
            chatId = chatId,
            runId = runId,
            state = state,
            approvals = approvals,
            questions = questions
        )
    }
}
