package sbtbiswas.AidenOnTheGo.push

enum class AidenPushActionKind { APPROVE, DENY, REPLY }

data class AidenPushAction(
    val kind: AidenPushActionKind,
    val label: String,
    val metadata: Map<String, String>
)

data class AidenPushNotification(
    val title: String,
    val body: String,
    val deepLink: String?,
    val channel: String,
    val actions: List<AidenPushAction>,
    val threadKey: String
)

object AidenPushContent {
    const val CHANNEL_ALERTS = "aiden_agent_alerts"
    const val CHANNEL_RESULTS = "aiden_agent_results"

    private val fixedCopy = mapOf(
        "approval" to "Needs your approval",
        "question" to "Has a question for you",
        "completed" to "Response complete",
        "failed" to "Response failed",
        "bot_needs_you" to "A Bot needs you",
        "bot_handoff" to "A Bot needs you",
        "scheduled_run" to "Scheduled task finished",
        "test" to "Test notification"
    )

    private val highPriorityKinds = setOf("approval", "question", "bot_needs_you", "bot_handoff", "test")

    fun from(data: Map<String, String>, keyFor: (String) -> ByteArray?): AidenPushNotification {
        val kind = data["kind"] ?: ""
        val thread = data["thread"] ?: "aiden"
        val pairing = data["pairing"] ?: ""
        val sealed = data["sealed"] ?: ""
        val channel = if (kind in highPriorityKinds) CHANNEL_ALERTS else CHANNEL_RESULTS
        val fallbackBody = fixedCopy[kind] ?: "New update from Aiden"

        val key = if (pairing.isNotEmpty()) keyFor(pairing) else null
        val preview = if (key != null && kind.isNotEmpty() && sealed.isNotEmpty()) {
            AidenPushSeal.open(key, kind, sealed)
        } else {
            null
        }

        if (preview == null) {
            return AidenPushNotification(
                title = "Aiden",
                body = fallbackBody,
                deepLink = null,
                channel = channel,
                actions = emptyList(),
                threadKey = thread
            )
        }

        val info = preview.userInfo ?: emptyMap()
        val actions = buildList {
            if (kind == "approval" && info["approvalID"] != null && info["chatID"] != null) {
                if (info["canAllow"] != "false" && preview.category != "aiden.run.approval.deny") {
                    add(AidenPushAction(AidenPushActionKind.APPROVE, "Approve", info))
                }
                add(AidenPushAction(AidenPushActionKind.DENY, "Deny", info))
            } else if (kind == "question" && preview.category == "aiden.run.question.reply" && info["questionID"] != null) {
                add(AidenPushAction(AidenPushActionKind.REPLY, "Reply", info))
            }
        }

        return AidenPushNotification(
            title = preview.title.ifBlank { "Aiden" },
            body = preview.body.ifBlank { fallbackBody },
            deepLink = preview.deepLink.ifBlank { null },
            channel = channel,
            actions = actions,
            threadKey = thread
        )
    }
}
