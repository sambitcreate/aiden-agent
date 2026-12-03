package sbtbiswas.AidenOnTheGo.models

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.KSerializer
import kotlinx.serialization.Required
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.descriptors.nullable
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import sbtbiswas.AidenOnTheGo.protocol.InstantIso8601Serializer
import java.time.Instant

@Serializable
enum class AidenConnectionMode {
    @SerialName("lan") LAN,
    @SerialName("tailscale") TAILSCALE,
    @SerialName("both") BOTH
}

@Serializable
enum class AidenDeviceType {
    @SerialName("iphone") IPHONE,
    @SerialName("ipad") IPAD,
    @SerialName("android_phone") ANDROID_PHONE,
    @SerialName("android_tablet") ANDROID_TABLET;

    /** Android identity requires a desktop that supports Android pairing. */
    val wireValue: String
        get() = when (this) {
            IPHONE -> "iphone"
            IPAD -> "ipad"
            ANDROID_PHONE, ANDROID_TABLET -> "android"
        }
}

/** Revision 71: `GET /server`'s `host`, what kind of computer this is. */
@Serializable
data class AidenServerHost(val platform: Platform, val kind: Kind) {
    @Serializable
    enum class Platform {
        @SerialName("darwin") DARWIN,
        @SerialName("linux") LINUX,
        @SerialName("other") OTHER
    }

    @Serializable
    enum class Kind {
        /** The Aiden app on a Mac or Linux desktop. */
        @SerialName("desktop") DESKTOP,
        /** The headless `aiden serve`. */
        @SerialName("server") SERVER
    }

    val isMac: Boolean get() = platform == Platform.DARWIN
    val isHeadlessServer: Boolean get() = kind == Kind.SERVER
}

/**
 * Reads `host` tolerantly: a platform this phone doesn't know is still a computer (`other`), and a
 * host it can't read at all is null, so it never fails `/server`.
 */
object AidenServerHostSerializer : KSerializer<AidenServerHost?> {
    @OptIn(ExperimentalSerializationApi::class)
    override val descriptor: SerialDescriptor = AidenServerHost.serializer().descriptor.nullable

    @OptIn(ExperimentalSerializationApi::class)
    override fun serialize(encoder: Encoder, value: AidenServerHost?) {
        if (value == null) encoder.encodeNull() else encoder.encodeSerializableValue(AidenServerHost.serializer(), value)
    }

    override fun deserialize(decoder: Decoder): AidenServerHost? {
        val element = (decoder as? JsonDecoder)?.decodeJsonElement()
            ?: return decoder.decodeSerializableValue(AidenServerHost.serializer())
        val fields = element as? JsonObject ?: return null
        val platform = (fields["platform"] as? JsonPrimitive)?.takeIf { it.isString }?.content ?: return null
        val kind = when ((fields["kind"] as? JsonPrimitive)?.takeIf { it.isString }?.content) {
            "desktop" -> AidenServerHost.Kind.DESKTOP
            "server" -> AidenServerHost.Kind.SERVER
            else -> return null
        }
        return AidenServerHost(
            platform = when (platform) {
                "darwin" -> AidenServerHost.Platform.DARWIN
                "linux" -> AidenServerHost.Platform.LINUX
                else -> AidenServerHost.Platform.OTHER
            },
            kind = kind
        )
    }
}

@Serializable
data class AidenServer(
    val protocolVersion: Int = AidenRemoteProtocol.VERSION,
    val instanceId: String,
    val name: String,
    val appVersion: String = "1.0.0",
    val capabilities: List<AidenRemoteCapability>,
    val serverCapabilities: List<AidenRemoteCapability>? = null,
    val features: List<String> = emptyList(),
    val deviceName: String? = null,
    val connectionMode: AidenConnectionMode = AidenConnectionMode.LAN,
    val minimumClientVersion: String? = null,
    @Serializable(with = InstantIso8601Serializer::class) val serverTime: Instant = Instant.now(),
    /** Revision 71: what kind of computer answers. A host this phone can't read is null. */
    @Serializable(with = AidenServerHostSerializer::class) val host: AidenServerHost? = null
) {
    init {
        if (instanceId.isEmpty() || instanceId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            capabilities.toSet().size != capabilities.size ||
            features.size > 32 ||
            features.toSet().size != features.size ||
            features.any { feature ->
                feature.length !in 1..64 || !FEATURE_TOKEN.matches(feature)
            } ||
            (capabilities.contains(AidenRemoteCapability.BOT_WRITE) && !capabilities.contains(AidenRemoteCapability.BOT_READ)) ||
            (serverCapabilities != null && (serverCapabilities.toSet().size != serverCapabilities.size || !serverCapabilities.containsAll(capabilities)))
        ) {
            throw AidenRemoteContractException.InvalidJson("Invalid Server model")
        }
        if (deviceName != null && (deviceName.isEmpty() || deviceName.length > 80 || deviceName.any { Character.isISOControl(it) })) {
            throw AidenRemoteContractException.InvalidJson("Invalid deviceName in Server model")
        }
    }

    val supportsChatSummaries: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_SUMMARIES_FEATURE)

    /** Revision 25: each Bot has one durable session addressed by Bot id. */
    val supportsBotDurableSession: Boolean
        get() = features.contains(AidenRemoteProtocol.BOT_DURABLE_SESSION_FEATURE)

    val supportsBotRoutines: Boolean
        get() = features.contains(AidenRemoteProtocol.BOT_ROUTINES_FEATURE)

    val supportsBotConnectionRequests: Boolean
        get() = features.contains(AidenRemoteProtocol.BOT_CONNECTION_REQUESTS_FEATURE)

    val supportsBotPresets: Boolean
        get() = features.contains(AidenRemoteProtocol.BOT_PRESETS_FEATURE)

    val supportsChatTasks: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_TASKS_FEATURE)

    val supportsChatAgents: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_AGENTS_FEATURE)

    val supportsChatRunInput: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_RUN_INPUT_FEATURE)

    val supportsQuestionPrompts: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_QUESTION_PROMPTS_FEATURE)

    val supportsChatSkills: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_SKILLS_FEATURE)

    /** The Mac renders conversation app control panels natively (revision 32). */
    val supportsChatUiPanels: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_UI_PANELS_FEATURE)

    /** The Mac can stop one running delegated agent; only meaningful with chat-agents-v1. */
    val supportsChatAgentInterrupt: Boolean
        get() = supportsChatAgents && features.contains(AidenRemoteProtocol.CHAT_AGENT_INTERRUPT_FEATURE)

    /** Row states, unread markers, and `POST /chats/{id}/read` (revision 18). */
    val supportsChatReadState: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_READ_STATE_FEATURE)

    /** Inbox triage writes (`POST /chats/{chatId}/triage`); Done and Snooze appear only with it. */
    val supportsChatTriage: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_TRIAGE_FEATURE)

    /**
     * `GET /chats/{chatId}/messages` pages that also carry the chat's metadata
     * (revisions 19 and 23). A revision-19 to 22 page has no title or model, so
     * refreshing from it would leave a desktop rename or model change unseen;
     * without both tokens the client keeps reading whole chats.
     */
    val supportsChatMessagesWindow: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_MESSAGES_WINDOW_FEATURE) &&
            features.contains(AidenRemoteProtocol.CHAT_MESSAGES_WINDOW_METADATA_FEATURE)

    /** `POST /chats/{id}/fork` (revision 21). */
    val supportsChatFork: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_FORK_FEATURE)

    /** Fork summaries and their retry, skip and cancel actions; only meaningful with chat-fork-v1. */
    val supportsChatForkSummary: Boolean
        get() = supportsChatFork && features.contains(AidenRemoteProtocol.CHAT_FORK_SUMMARY_FEATURE)

    /** The Mac offers the phone-scoped `runs:observe` / `runs:control` subset. */
    val supportsPhoneRunControl: Boolean
        get() = features.contains(AidenRemoteProtocol.PHONE_RUN_CONTROL_FEATURE)

    /** The Mac offers the phone-scoped `simulators:mobile` grant (revision 26). */
    val supportsMobileSimulators: Boolean
        get() = features.contains(AidenRemoteProtocol.MOBILE_SIMULATORS_FEATURE)

    /** A Bot's memory can be read and edited from this phone (revision 27). */
    val supportsBotMemory: Boolean
        get() = features.contains(AidenRemoteProtocol.BOT_MEMORY_FEATURE)

    /** Routine proposals, the daily check-in suggestion and the routine notification feed (revision 27). */
    val supportsBotProactive: Boolean
        get() = features.contains(AidenRemoteProtocol.BOT_PROACTIVE_FEATURE)

    /**
     * The Mac offers `bot:cards` in its capability list, so this phone asks for it (as on iOS).
     * The memory and proactive features alone are not an offer: a host refuses a `bot:*` opt-in
     * it doesn't list, and that refusal would fail the whole progress-grant call.
     */
    val offersBotCards: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.BOT_CARDS) == true

    /**
     * The Mac offers `bot:activity` (revision 30) in its capability list, so this phone asks for
     * it (FR-m3: the same rule as iOS). A Mac offers it only while it announces `bot-activity-v1`.
     */
    val offersBotActivity: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.BOT_ACTIVITY) == true

    /** Announced and held: show the status line, Steer and Queue, Queued bubbles and Chat activity. */
    val supportsBotActivity: Boolean
        get() = features.contains(AidenRemoteProtocol.BOT_ACTIVITY_FEATURE) && capabilities.contains(AidenRemoteCapability.BOT_ACTIVITY)

    /**
     * The Mac offers `bot:handoffs` (revision 37). There is no `/server` feature token: the
     * offer in `serverCapabilities` is the whole signal, and this phone asks for it in a call of
     * its own, so a Mac that refuses the name can't take another grant down with it.
     */
    val offersBotHandoffs: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.BOT_HANDOFFS) == true

    /** The Mac offers `bot:handoff-notes` (revision 40). Only a Mac serving hand-offs offers it. */
    val offersBotHandoffNotes: Boolean
        get() = offersBotHandoffs && serverCapabilities?.contains(AidenRemoteCapability.BOT_HANDOFF_NOTES) == true

    /** The Mac offers `bot:handoff-on-mac` (revision 43). Only a Mac serving hand-offs offers it. */
    val offersBotHandoffOnMac: Boolean
        get() = offersBotHandoffs && serverCapabilities?.contains(AidenRemoteCapability.BOT_HANDOFF_ON_MAC) == true

    /** Offered and held: show hand-off cards, the paused state, and Pause and Resume. */
    val supportsBotHandoffs: Boolean
        get() = offersBotHandoffs && capabilities.contains(AidenRemoteCapability.BOT_HANDOFFS)

    /**
     * The Mac offers `schedule:cards` (revision 39). Like `bot:handoffs`, the offer
     * in `serverCapabilities` is the whole signal, and this phone asks for it in a call of its own.
     */
    val offersScheduleCards: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.SCHEDULE_CARDS) == true

    /**
     * Offered and held: scheduled-task approvals may carry a `schedule` card. Informational
     * only; the card renders whenever an approval carries a valid one.
     */
    val supportsScheduleCards: Boolean
        get() = offersScheduleCards && capabilities.contains(AidenRemoteCapability.SCHEDULE_CARDS)

    /**
     * The Mac offers `bot:images` (revision 45). Like `schedule:cards`, the offer in
     * `serverCapabilities` is the whole signal, and this phone asks for it in a call of its own.
     */
    val offersBotImages: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.BOT_IMAGES) == true

    /** Offered and held: a Bot's chat shows the images it shared instead of a line about them. */
    val supportsBotImages: Boolean
        get() = offersBotImages && capabilities.contains(AidenRemoteCapability.BOT_IMAGES)

    /** Open-work text requires both Bot visibility and chat visibility, plus negotiation. */
    val supportsBotOpenWork: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.BOT_OPEN_WORK) == true &&
            capabilities.containsAll(listOf(AidenRemoteCapability.BOT_OPEN_WORK, AidenRemoteCapability.BOT_READ, AidenRemoteCapability.CHAT_READ))

    /** Pair metadata does not require chat content permission. */
    val supportsBotPeers: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.BOT_PEERS) == true &&
            capabilities.containsAll(listOf(AidenRemoteCapability.BOT_PEERS,AidenRemoteCapability.BOT_READ))
    val supportsBotPeerExchanges: Boolean
        get() = supportsBotPeers && capabilities.contains(AidenRemoteCapability.CHAT_READ)

    /** Routine configuration and run facts require Bot and chat visibility (revision 59). */
    val supportsBotRoutineModels: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.BOT_ROUTINE_MODELS) == true &&
            capabilities.containsAll(listOf(AidenRemoteCapability.BOT_ROUTINE_MODELS, AidenRemoteCapability.BOT_READ, AidenRemoteCapability.CHAT_READ))

    /** Offered and held (revision 59): this phone can inspect connector watches. */
    val supportsBotWatches: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.BOT_WATCHES) == true &&
            capabilities.contains(AidenRemoteCapability.BOT_WATCHES) && capabilities.contains(AidenRemoteCapability.BOT_READ)

    /**
     * The Mac offers `bot:issues` (revision 42). There is no `/server` feature token: the offer
     * in `serverCapabilities` is the whole signal, and this phone asks for it in a call of its own.
     */
    val offersBotIssues: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.BOT_ISSUES) == true

    /** Offered and held: show the Bot's "Needs you" cards and their actions. */
    val supportsBotIssues: Boolean
        get() = offersBotIssues && capabilities.contains(AidenRemoteCapability.BOT_ISSUES)

    /** Offered and held (revision 49): a Workspace chat lists what it has running on the Mac. */
    val supportsBackgroundJobs: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.CHAT_JOBS) == true &&
            capabilities.contains(AidenRemoteCapability.CHAT_JOBS)

    /** Offered and held (revision 50): pictures go to the upload routes as their own bytes. */
    val supportsRawUploads: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.ATTACHMENTS_RAW) == true &&
            capabilities.contains(AidenRemoteCapability.ATTACHMENTS_RAW)

    /**
     * Offered and held (revision 53), with `git:write` and `chat:write`: an empty Workspace chat
     * may start in a new worktree on the Mac.
     */
    val supportsNewWorktrees: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.CHAT_NEW_WORKTREE) == true &&
            capabilities.contains(AidenRemoteCapability.CHAT_NEW_WORKTREE) &&
            capabilities.contains(AidenRemoteCapability.GIT_WRITE) &&
            capabilities.contains(AidenRemoteCapability.CHAT_WRITE)

    /**
     * Offered and held (revision 64), with `chat:write`: a chat whose folder is gone may be
     * continued in a new chat in another workspace.
     */
    val supportsContinueInNewChat: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.CHAT_CONTINUE_IN_NEW_CHAT) == true &&
            capabilities.contains(AidenRemoteCapability.CHAT_CONTINUE_IN_NEW_CHAT) &&
            capabilities.contains(AidenRemoteCapability.CHAT_WRITE)

    /**
     * Chat messages may carry inline `visuals` (revision 28). Informational:
     * the transcript renders whatever visuals a message carries.
     */
    val supportsChatVisuals: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_VISUALS_FEATURE)

    /** A tapped visual snapshot opens the Mac's interactive viewer document (revision 35). */
    val supportsChatVisualViewer: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_VISUAL_VIEWER_FEATURE)

    /** A browser recording's Play reads the video from the Mac (revision 46). */
    val supportsBrowserRecordings: Boolean
        get() = features.contains(AidenRemoteProtocol.CHAT_BROWSER_RECORDINGS_FEATURE)

    /** The chat and Bot screens show the spending notice with Allow more (revision 47). */
    val supportsSpendingLimits: Boolean
        get() = features.contains(AidenRemoteProtocol.SPENDING_LIMITS_FEATURE)

    companion object {
        private val FEATURE_TOKEN = Regex("^[a-z0-9][a-z0-9-]{0,63}$")
    }
}

@Serializable
data class AidenPairingBootstrap(
    @Required val protocolVersion: Int = AidenRemoteProtocol.VERSION,
    val instanceId: String,
    val endpoint: String,
    val serverSpkiSha256: String,
    val secret: String,
    @Serializable(with = InstantIso8601Serializer::class) val expiresAt: Instant
) {
    fun validated(at: Instant = Instant.now()): AidenPairingBootstrap {
        if (protocolVersion != AidenRemoteProtocol.VERSION) throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingBootstrapException.UnsupportedProtocol
        if (instanceId.isEmpty() || instanceId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH) throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingBootstrapException.InvalidInstance
        if (!AidenRemoteProtocol.isCanonicalAidenEndpoint(endpoint)) throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingBootstrapException.InvalidEndpoint
        if (!SPKI_PIN.matches(serverSpkiSha256) || decodedLength(serverSpkiSha256.removePrefix("sha256/"), urlSafe = false) != 32) {
            throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingBootstrapException.InvalidFingerprint
        }
        if (!isPairingSecret(secret)) throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingBootstrapException.WeakSecret
        if (!expiresAt.isAfter(at)) throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingBootstrapException.Expired
        if (java.time.Duration.between(at, expiresAt).seconds > 300) throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingBootstrapException.ExcessiveTTL
        return this
    }

    fun isValidAt(now: Instant): Boolean = try {
        validated(now)
        true
    } catch (_: Exception) {
        false
    }

    companion object {
        private val SPKI_PIN = Regex("^sha256/[A-Za-z0-9+/]{43}=$")
        private val PAIRING_SECRET = Regex("^[A-Za-z0-9_-]{43}$")

        /** A pairing secret or credential: 43 base64url characters that decode to 32 bytes. */
        internal fun isPairingSecret(value: String): Boolean =
            PAIRING_SECRET.matches(value) && decodedLength(value, urlSafe = true) == 32

        internal fun decodedLength(value: String, urlSafe: Boolean): Int? = try {
            (if (urlSafe) java.util.Base64.getUrlDecoder() else java.util.Base64.getDecoder()).decode(value).size
        } catch (_: IllegalArgumentException) {
            null
        }
    }
}

@Serializable
data class AidenPairingTrust(
    val mode: String,
    @SerialName("caCertificateDerBase64") val caCertificateDerBase64: String? = null
) {
    val caCertificateDER: String? get() = caCertificateDerBase64

    /** The two trust shapes a desktop writes: system roots with no CA, or one canonical private CA. */
    fun validated(): AidenPairingTrust {
        when (mode) {
            "system" -> if (caCertificateDerBase64 != null) throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingPayloadException.InvalidTrust
            "private-ca" -> {
                val value = caCertificateDerBase64
                val decoded = try {
                    value?.takeIf { it.isNotEmpty() }?.let { java.util.Base64.getDecoder().decode(it) }
                } catch (_: IllegalArgumentException) {
                    null
                }
                if (decoded == null || decoded.size > AidenRemoteProtocol.MAX_PAIRING_PAYLOAD_BYTES ||
                    java.util.Base64.getEncoder().encodeToString(decoded) != value
                ) {
                    throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingPayloadException.InvalidCACertificateData
                }
            }
            else -> throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingPayloadException.InvalidTrust
        }
        return this
    }
}

@Serializable
data class AidenPairingPayload(
    @Required val kind: String = "aiden-pairing-v1",
    val bootstrap: AidenPairingBootstrap,
    val trust: AidenPairingTrust
) {
    fun validated(at: Instant = Instant.now()): AidenPairingPayload {
        if (kind != "aiden-pairing-v1") throw sbtbiswas.AidenOnTheGo.protocol.AidenPairingPayloadException.InvalidKind
        bootstrap.validated(at)
        trust.validated()
        return this
    }

    fun isValidAt(now: Instant): Boolean = try {
        validated(now)
        true
    } catch (_: Exception) {
        false
    }
}

@Serializable
data class AidenManualPairingBootstrap(
    @Required val kind: String = "aiden-manual-pairing-v1",
    @Required val protocolVersion: Int = AidenRemoteProtocol.VERSION,
    val sessionId: String,
    @Serializable(with = InstantIso8601Serializer::class) val expiresAt: Instant,
    val salt: String,
    val nonce: String,
    val ciphertext: String,
    val tag: String
)

@Serializable
data class AidenManualPairingResponse(
    val code: String,
    val payload: String,
    val bootstrap: AidenManualPairingBootstrap
)

@Serializable
data class AidenPairingExchange(
    @Required val protocolVersion: Int = AidenRemoteProtocol.VERSION,
    val instanceId: String,
    val deviceId: String,
    val credential: String,
    val capabilities: List<AidenRemoteCapability>,
    val endpoint: String,
    val serverSpkiSha256: String,
    val displayName: String? = null
) {
    /**
     * The exchange must describe the desktop the bootstrap named: the same instance, address and
     * pin, a well-formed credential, and only the pairing vocabulary. Grants beyond it are
     * negotiated later, never handed out at pairing. Mirrors iOS `PairingExchange.validated(against:)`.
     */
    fun validatedAgainst(bootstrap: AidenPairingBootstrap): AidenPairingExchange {
        val capabilitySet = capabilities.toSet()
        if (protocolVersion != AidenRemoteProtocol.VERSION ||
            instanceId.isEmpty() || instanceId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            deviceId.isEmpty() || deviceId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            instanceId != bootstrap.instanceId ||
            !AidenRemoteProtocol.isCanonicalAidenEndpoint(endpoint) ||
            endpoint != bootstrap.endpoint ||
            serverSpkiSha256 != bootstrap.serverSpkiSha256 ||
            !AidenPairingBootstrap.isPairingSecret(credential) ||
            capabilitySet.size != capabilities.size ||
            !AidenRemoteCapability.V1_KNOWN.containsAll(capabilitySet) ||
            (capabilitySet.contains(AidenRemoteCapability.BOT_WRITE) && !capabilitySet.contains(AidenRemoteCapability.BOT_READ)) ||
            (displayName != null && displayName.codePointCount(0, displayName.length) > 80)
        ) {
            throw AidenRemoteContractException.InvalidPairingExchange
        }
        return this
    }
}

@Serializable
data class AidenInstallation(
    val instanceId: String,
    val deviceId: String,
    var name: String,
    val endpoint: String,
    val serverSpkiSha256: String,
    val pairingTrust: AidenPairingTrust? = null,
    val credentialScope: String = makeCredentialScope(instanceId, deviceId),
    var deviceCapabilities: List<AidenRemoteCapability>,
    var serverCapabilities: List<AidenRemoteCapability>? = null,
    @Serializable(with = InstantIso8601Serializer::class) val createdAt: Instant,
    @Serializable(with = InstantIso8601Serializer::class) var lastConnectedAt: Instant? = null,
    /**
     * The feature tokens the Mac's `/server` last announced to this pairing, or null before it
     * first answered. With the persisted grants they stand in for `/server` while it is still on
     * its way (R21), so a cold offline start keeps what this pairing could do.
     */
    val serverFeatures: List<String>? = null
) {
    val id: String get() = instanceId

    /** The Mac last announced `bot-activity-v1` and this pairing holds `bot:activity` (R21). */
    val cachedBotActivitySupported: Boolean
        get() = serverFeatures?.contains(AidenRemoteProtocol.BOT_ACTIVITY_FEATURE) == true &&
            hasNegotiatedAccess(AidenRemoteCapability.BOT_ACTIVITY)

    val isBotsEligible: Boolean
        get() = hasNegotiatedAccess(AidenRemoteCapability.BOT_READ)

    val canWriteBots: Boolean
        get() = isBotsEligible && hasNegotiatedAccess(AidenRemoteCapability.BOT_WRITE)

    /**
     * Revision 61: the host advertises `approval:cards`, so this phone uses the client-only pieces
     * that go with the new Bot UX: two-step Take control, the single messaging switch, the
     * per-device Show tool activity switch and Disable a tool. An `aiden serve` host advertises
     * `approval:cards` too, so this is true there as well; that is safe, because each piece uses
     * only routes and fields older hosts already have (the `done` / `skipped` hand-off answers,
     * the two stored messaging directions, `PATCH /bots/{botId}/capabilities`).
     */
    val offersBotUx: Boolean
        get() = serverCapabilities?.contains(AidenRemoteCapability.APPROVAL_CARDS) == true

    fun hasNegotiatedAccess(capability: AidenRemoteCapability): Boolean {
        return deviceCapabilities.contains(capability) &&
                serverCapabilities?.contains(capability) == true
    }

    init {
        if (instanceId.isEmpty() || instanceId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            deviceId.isEmpty() || deviceId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            deviceCapabilities.toSet().size != deviceCapabilities.size ||
            (deviceCapabilities.contains(AidenRemoteCapability.BOT_WRITE) && !deviceCapabilities.contains(AidenRemoteCapability.BOT_READ)) ||
            (serverCapabilities != null && (serverCapabilities!!.toSet().size != serverCapabilities!!.size || !serverCapabilities!!.containsAll(deviceCapabilities)))
        ) {
            throw AidenRemoteContractException.InvalidJson("Invalid Installation model")
        }
    }

    companion object {
        fun makeCredentialScope(instanceId: String, deviceId: String): String = "$instanceId:$deviceId"
    }
}
