package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.JsonNull

internal fun AidenDemoFixtures.approvalModePayload(): Map<String, Any?> = AidenDemoJson.map(
    "mode" to "ask",
    "autoAvailable" to true
)

internal fun AidenDemoFixtures.approvalRulesPayload(): Map<String, Any?> = AidenDemoJson.map(
    "rows" to listOf(
        AidenDemoJson.map(
            "ref" to AidenDemoJson.map("source" to "rule", "id" to "rule_demo_01"),
            "group" to "allow", "title" to "github.com", "kind" to "Site",
            "scope" to AidenDemoJson.map("kind" to "mac"),
            "decisions" to listOf("allow", "ask", "block")
        ),
        AidenDemoJson.map(
            "ref" to AidenDemoJson.map("source" to "rule", "id" to "rule_demo_02"),
            "group" to "block", "title" to "Send email", "kind" to "Tool",
            "scope" to AidenDemoJson.map("kind" to "workspace", "label" to "Docs"),
            "decisions" to listOf("allow", "ask", "block")
        ),
        AidenDemoJson.map(
            "ref" to AidenDemoJson.map("source" to "rule", "id" to "rule_demo_03"),
            "group" to "ask", "title" to "When a Bot wants to post in public channels",
            "kind" to "When a Bot wants to",
            "scope" to AidenDemoJson.map("kind" to "mac"),
            "decisions" to listOf("ask", "block"),
            "handOff" to AidenDemoJson.map("on" to true)
        ),
        AidenDemoJson.map(
            "ref" to AidenDemoJson.map(
                "source" to "workspace-mac",
                "workspaceId" to AidenDemoIds.WORKSPACE_APP,
                "grant" to "shell"
            ),
            "group" to "mac", "title" to "Run commands", "kind" to "Mac",
            "scope" to AidenDemoJson.map("kind" to "workspace", "label" to "Aiden Agent"),
            "decisions" to emptyList<String>()
        )
    )
)

internal fun AidenDemoFixtures.approvalRulePickerPayload(): Map<String, Any?> = AidenDemoJson.map(
    "options" to listOf(
        AidenDemoJson.map(
            "target" to AidenDemoJson.map("kind" to "tool", "tool" to "send_email"),
            "label" to "Send email",
            "group" to "Aiden"
        ),
        AidenDemoJson.map(
            "target" to AidenDemoJson.map("kind" to "tool", "tool" to "run_command"),
            "label" to "Run commands",
            "group" to "Aiden"
        ),
        AidenDemoJson.map(
            "target" to AidenDemoJson.map("kind" to "connector", "serverId" to "calendar"),
            "label" to "Calendar",
            "group" to "Connected apps",
            "description" to "Every tool of this app"
        )
    )
)

internal fun AidenDemoFixtures.readAloudStatusPayload(chatId: String?): Map<String, Any?> = AidenDemoJson.map(
    "enabled" to true,
    "ready" to true,
    "settingsRevision" to "read_aloud_settings_1",
    "source" to chatId?.let { id ->
        AidenDemoJson.map(
            "chatId" to id,
            "messageId" to "message_${id}_assistant",
            "sourceRevision" to "read_aloud_source_1"
        )
    },
    "job" to JsonNull
).let { payload ->
    if (payload["source"] == null) payload.remove("source")
    payload
}

internal fun AidenDemoFixtures.speechStatusPayload(): Map<String, Any?> = AidenDemoJson.map(
    "engine" to AidenDemoJson.map("ready" to true, "error" to JsonNull),
    "selectedModelId" to selectedSpeechModelId,
    "models" to listOf(
        AidenDemoJson.map(
            "id" to "parakeet-v3",
            "name" to "Parakeet TDT 0.6B v3",
            "description" to "Fast and accurate across 25 European languages.",
            "sizeLabel" to "487 MB",
            "languagesLabel" to "25 languages",
            "recommended" to true,
            "installed" to true
        ),
        AidenDemoJson.map(
            "id" to "whisper-turbo",
            "name" to "Whisper Large v3 Turbo",
            "description" to "Broadest language coverage. Slower than the others.",
            "sizeLabel" to "564 MB",
            "languagesLabel" to "99 languages",
            "recommended" to false,
            "installed" to false
        )
    ),
    "input" to AidenDemoJson.map(
        "encoding" to "pcm_s16le",
        "sampleRate" to 16_000,
        "channels" to 1,
        "maximumSeconds" to 60,
        "partialResults" to false
    )
)

internal fun AidenDemoFixtures.liveVoiceStatusPayload(): Map<String, Any?> = AidenDemoJson.map(
    "available" to true,
    "camera" to true,
    "maxDurationSeconds" to 900
)

internal fun AidenDemoFixtures.liveVoiceStartPayload(): Map<String, Any?> = AidenDemoJson.map(
    "sessionId" to AidenDemoIds.LIVE_VOICE_SESSION_ID,
    "input" to AidenDemoJson.map(
        "encoding" to "pcm_s16le",
        "sampleRate" to 16_000,
        "channels" to 1,
        "chunkMs" to 40,
        "maxBytesPerPost" to 12800
    ),
    "output" to AidenDemoJson.map(
        "encoding" to "pcm_s16le",
        "sampleRate" to 24_000,
        "channels" to 1
    ),
    "camera" to true,
    "maxDurationSeconds" to 900
)
