package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Request
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoBootstrap
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoIds
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoLaunch
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoRoute
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoScenario
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoTheme
import sbtbiswas.AidenOnTheGo.features.settings.AidenRemoteClientSettings
import sbtbiswas.AidenOnTheGo.models.AidenApprovalDecision
import sbtbiswas.AidenOnTheGo.models.AidenApprovalScope
import sbtbiswas.AidenOnTheGo.models.AidenBotMemoryEdit
import sbtbiswas.AidenOnTheGo.models.AidenBotPlanDecision
import sbtbiswas.AidenOnTheGo.models.AidenBotPlanRespondRequest
import sbtbiswas.AidenOnTheGo.models.AidenBotSettingsChangeDecision
import sbtbiswas.AidenOnTheGo.models.AidenBotSkillProposalDecision
import sbtbiswas.AidenOnTheGo.models.AidenBotLessonDecision
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenChatTriageChange
import sbtbiswas.AidenOnTheGo.models.AidenBotLessonEntry
import sbtbiswas.AidenOnTheGo.models.AidenBotSettingsChangeEntry
import sbtbiswas.AidenOnTheGo.models.AidenBotSkillProposalEntry
import sbtbiswas.AidenOnTheGo.models.AidenOpenWorkEvidenceKind
import sbtbiswas.AidenOnTheGo.models.AidenQuestionAnswer
import sbtbiswas.AidenOnTheGo.models.AidenQuestionRespondRequest
import sbtbiswas.AidenOnTheGo.models.AidenTurnStart
import sbtbiswas.AidenOnTheGo.models.AidenVisualDocumentScheme
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePatch
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.models.AidenBotMemoryTarget
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceWire
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.time.Instant
import java.util.UUID

class AidenDemoHarnessTest {
    private fun session(scenario: AidenDemoScenario, route: AidenDemoRoute = scenario.defaultRoute): Pair<AidenDemoBootstrapResult, AidenRemoteClient> {
        val launch = AidenDemoLaunch(scenario = scenario, route = route)
        val session = AidenDemoBootstrap.start(launch, now = FIXED_NOW)
        val client = session.client() ?: error("Demo scenario $scenario has no paired machine")
        return AidenDemoBootstrapResult(session) to client
    }

    private data class AidenDemoBootstrapResult(val session: sbtbiswas.AidenOnTheGo.features.demo.AidenDemoSession)

    private fun health(session: AidenDemoBootstrapResult, client: AidenRemoteClient) = runBlocking {
        val installation = session.session.installation()!!
        val request = Request.Builder().url("${installation.endpoint}/health").get().build()
        OkHttpClient.Builder().addInterceptor(session.session.interceptor).build().newCall(request).execute().use { response ->
            assertEquals(200, response.code)
            val text = response.body?.string().orEmpty()
            assertTrue(text.contains("\"ok\":true"))
            assertTrue(text.contains("\"protocolVersion\":1"))
        }
        val server = client.server()
        assertEquals(1, server.protocolVersion)
        assertEquals(installation.instanceId, server.instanceId)
        assertTrue(server.features.contains("chat-summaries-v1"))
    }

    @Test
    fun scenarioLaunchParsingSupportsScenariosThemeRoutesAndMachines() {
        val launch = AidenDemoLaunch.fromExtras(
            mapOf(
                AidenDemoLaunch.EXTRA_SCENARIO to "full",
                AidenDemoLaunch.EXTRA_THEME to "dark",
                AidenDemoLaunch.EXTRA_ROUTE to "chat:chat_studio_1"
            )
        )
        assertNotNull(launch)
        assertEquals(AidenDemoScenario.FULL, launch!!.scenario)
        assertEquals(AidenDemoTheme.DARK, launch.theme)
        assertEquals(AidenDemoRoute.Chat(AidenDemoIds.CHAT_STUDIO_1), launch.route)
        assertEquals(listOf("Studio Mac", "MacBook Pro"), launch.machines.map { it.displayName })
        assertEquals(listOf("demo-studio.aiden.local", "demo-laptop.aiden.local"), launch.machines.map { it.host })

        for (route in listOf(
            "home" to AidenDemoRoute.Home,
            "inbox" to AidenDemoRoute.Inbox,
            "chats" to AidenDemoRoute.Chats,
            "bots" to AidenDemoRoute.Bots,
            "workspaces" to AidenDemoRoute.Workspaces,
            "usage" to AidenDemoRoute.Usage,
            "scheduled" to AidenDemoRoute.Scheduled,
            "settings" to AidenDemoRoute.Settings,
            "appearance" to AidenDemoRoute.Appearance,
            "pairing" to AidenDemoRoute.Pairing,
            "search" to AidenDemoRoute.Search,
            "machines" to AidenDemoRoute.Machines,
            "bot:bot_scout" to AidenDemoRoute.Bot(AidenDemoIds.BOT_SCOUT),
            "artifacts:workspace_app" to AidenDemoRoute.Artifacts(AidenDemoIds.WORKSPACE_APP)
        )) {
            assertEquals(route.second, AidenDemoRoute.parse(route.first))
        }
        assertNull(AidenDemoLaunch.fromExtras(emptyMap()))
        var failed = false
        try {
            AidenDemoLaunch.fromExtras(mapOf(AidenDemoLaunch.EXTRA_SCENARIO to "not-a-scenario"))
        } catch (_: IllegalArgumentException) {
            failed = true
        }
        assertTrue("Unknown scenarios must fail loudly rather than quietly opening real machines", failed)

        for (scenario in AidenDemoScenario.entries) {
            val parsed = AidenDemoScenario.fromWire(scenario.wireValue)
            assertEquals(scenario, parsed)
        }
        val unpaired = AidenDemoBootstrap.start(AidenDemoLaunch(AidenDemoScenario.UNPAIRED), FIXED_NOW)
        assertTrue(unpaired.installations.isEmpty())
        assertNull(unpaired.client())
        assertEquals(AidenDemoRoute.Pairing, unpaired.route)
    }

    @Test
    fun demoInterceptorBlocksNonDemoHostsAndDebugGateRejectsIntent() {
        val session = AidenDemoBootstrap.start(AidenDemoLaunch(AidenDemoScenario.FULL), FIXED_NOW)
        val client = OkHttpClient.Builder().addInterceptor(session.interceptor).build()
        var blocked: IOException? = null
        try {
            client.newCall(
                Request.Builder().url("https://example.com/health").get().build()
            ).execute().use { }
        } catch (failure: IOException) {
            blocked = failure
        }
        assertNotNull(blocked)
        assertTrue(blocked!!.message.orEmpty().contains("example.com"))
        assertNull(AidenDemoBootstrap.fromIntent(null, isDebuggable = false))
        assertNull(AidenDemoBootstrap.fromIntent(null, isDebuggable = true))
    }

    @Test
    fun fullScenarioStrictClientDecodesEveryCoreEndpoint() = runBlocking {
        val (bootstrap, client) = session(AidenDemoScenario.FULL)
        health(bootstrap, client)

        val workspaces = client.workspaces()
        assertEquals("Aiden Agent", workspaces.first { it.id == AidenDemoIds.WORKSPACE_APP }.name)
        assertEquals("feature/mobile", workspaces.first { it.id == AidenDemoIds.WORKSPACE_APP }.git?.branch)
        assertEquals(2, workspaces.first { it.id == AidenDemoIds.WORKSPACE_APP }.git?.uncommitted)
        assertTrue(workspaces.any { it.noWorkspace })

        val chats = client.chats()
        assertTrue(chats.isNotEmpty())
        val inbox = client.chatSummaryPage()
        assertTrue(inbox.summaries.isNotEmpty())
        assertTrue(inbox.summaries.any { it.id == AidenDemoIds.CHAT_STUDIO_1 && it.rowState == AidenChatRowState.NEEDS_APPROVAL })
        assertTrue(inbox.summaries.any { it.id == AidenDemoIds.CHAT_STUDIO_3 && it.rowState == AidenChatRowState.NEEDS_INPUT })
        assertTrue(inbox.summaries.any { it.inboxBucket?.wire == "needs_you" })

        val detail = client.chat(AidenDemoIds.CHAT_STUDIO_1)
        assertEquals(AidenDemoIds.CHAT_STUDIO_1, detail.id)
        val reply = detail.messages.last()
        assertTrue(reply.text.contains("| Suite | Before | After |"))
        assertTrue(reply.text.contains("```swift"))
        assertTrue(reply.text.contains("<svg"))
        assertNotNull(reply.visuals?.firstOrNull { it.id == AidenDemoIds.VISUAL_WEEKLY })
        val window = client.messagesWindow(AidenDemoIds.CHAT_STUDIO_1)
        assertEquals(AidenDemoIds.CHAT_STUDIO_1, window.chatId)
        assertTrue(window.messages.isNotEmpty())
        assertEquals(AidenDemoIds.CHAT_STUDIO_5, client.chat(AidenDemoIds.CHAT_STUDIO_5).id)
        assertNotNull(client.chat(AidenDemoIds.CHAT_STUDIO_5).messages.last().timeline?.steps?.firstOrNull())

        val bots = client.bots()
        assertTrue(bots.bots.any { it.id == AidenDemoIds.BOT_SCOUT && it.sessionState?.name == "IDLE" })
        assertTrue(bots.bots.any { it.id == AidenDemoIds.BOT_RELAY && it.sessionState?.name == "RUNNING" })
        assertNotNull(bots.bots.first { it.id == AidenDemoIds.BOT_SCOUT }.lastActiveAt)
        val scout = client.bot(AidenDemoIds.BOT_SCOUT)
        assertEquals(AidenDemoIds.BOT_SCOUT, scout.id)
        val scoutSession = client.botSession(AidenDemoIds.BOT_SCOUT)
        assertEquals(AidenDemoIds.BOT_SCOUT, scoutSession.botId)
        val relaySession = client.botSession(AidenDemoIds.BOT_RELAY)
        assertEquals(AidenDemoIds.BOT_RELAY, relaySession.botId)

        val usage = client.usage()
        assertTrue(usage.totals.requests > 0)
        assertTrue(usage.days.isNotEmpty())
        assertTrue(usage.models.isNotEmpty())
        val monthUsage = client.usage("month")
        assertEquals("month", monthUsage.range)

        val spending = client.botSpending()
        assertTrue(spending.bots.isNotEmpty())
        assertTrue(spending.bots.all { it.spentUsd > 0 })
        assertNotNull(spending.periodStart)

        val artifacts = client.workspaceArtifacts(AidenDemoIds.WORKSPACE_APP)
        assertTrue(artifacts.artifacts.any { it.id == AidenDemoIds.ARTIFACT_RELEASE_CHECKLIST })
        assertEquals(
            "Release checklist",
            artifacts.artifacts.first { it.id == AidenDemoIds.ARTIFACT_RELEASE_CHECKLIST }.title
        )
        val artifactHtml = client.workspaceArtifactDocument(
            AidenDemoIds.WORKSPACE_APP,
            AidenDemoIds.ARTIFACT_RELEASE_CHECKLIST,
            AidenVisualDocumentScheme.DARK,
            "aiden"
        )
        assertTrue(artifactHtml.contains("Release checklist"))
        assertTrue(artifactHtml.contains("#1c1c1e"))
        val visualHtml = client.visualDocument(
            AidenDemoIds.CHAT_STUDIO_1,
            AidenDemoIds.VISUAL_WEEKLY,
            AidenVisualDocumentScheme.LIGHT,
            "aiden"
        )
        assertTrue(visualHtml.contains("Upload retries this week"))
        assertTrue(visualHtml.contains("AidenVisualBridge"))

        val keepAwake = client.keepAwake()
        assertTrue(keepAwake.supported)
        assertTrue(keepAwake.enabled)
        assertEquals(true, keepAwake.active)
        val updatedKeepAwake = client.updateKeepAwake(keepAwake.revision, false)
        assertFalse(updatedKeepAwake.enabled)
        assertFalse(updatedKeepAwake.active == true)

        val tasks = client.scheduledTasks()
        assertEquals(4, tasks.size)
        assertTrue(tasks.any { it.id == "task_inbox_triage" && it.running })
        assertTrue(tasks.any { it.id == "task_test_sweep" && it.lastResult?.name == "ERROR" })
        val runs = client.scheduledRuns("task_morning_brief")
        assertTrue(runs.isNotEmpty())
        val notifications = client.scheduledRunNotifications()
        assertTrue(notifications.notifications.any { it.status == "failed" })
        val settings = client.scheduledSettings()
        assertTrue(settings.enabled)
        val paused = client.pauseScheduledTask("task_morning_brief", tasks.first { it.id == "task_morning_brief" }.revision)
        assertFalse(paused.enabled)
        val resumed = client.resumeScheduledTask("task_morning_brief", paused.revision)
        assertTrue(resumed.enabled)

        val catalog = client.modelCatalog()
        assertTrue(catalog.providers.any { it.id == "demo" })
        assertTrue(catalog.providers.first { it.id == "demo" }.models.isNotEmpty())
        val settingsProviders = AidenRemoteClientSettings(client).providers()
        assertTrue(settingsProviders.isNotEmpty())
        val memorySettings = client.memorySettings()
        assertTrue(memorySettings.enabled)
        val updatedMemory = client.updateMemorySettings(memorySettings.revision, false)
        assertFalse(updatedMemory.enabled)

        assertNotNull(client.botCapabilityCatalog(AidenDemoIds.BOT_SCOUT))
        assertTrue(client.botPresets().presets.isNotEmpty())
        assertTrue(client.botRoutines(AidenDemoIds.BOT_SCOUT).routines.isNotEmpty())
        assertTrue(client.botMemory(AidenDemoIds.BOT_SCOUT).memory.entries.isNotEmpty())
        assertTrue(client.botOpenWork(AidenDemoIds.BOT_SCOUT).items.isNotEmpty())
        assertTrue(client.botWatches(AidenDemoIds.BOT_SCOUT).watches.isNotEmpty())
        assertEquals(AidenDemoIds.BOT_SCOUT, client.botPeers(AidenDemoIds.BOT_SCOUT).botId)
        assertTrue(client.botPeerExchanges(AidenDemoIds.BOT_SCOUT).exchanges.isNotEmpty())
        assertTrue(client.botConversations().conversations.isNotEmpty())
        assertTrue(client.botAllowed(AidenDemoIds.BOT_SCOUT).entries.isNotEmpty())
        assertTrue(client.botRoutineModelDirectory(AidenDemoIds.BOT_SCOUT).routines.isNotEmpty())
        val routineId = AidenDemoIds.ROUTINE_SCOUT_MORNING_BRIEF
        val routineSettings = client.botRoutineModelSettings(AidenDemoIds.BOT_SCOUT, routineId)
        assertEquals(routineId, routineSettings.routineId)
        assertTrue(client.botRoutineModelCatalog(AidenDemoIds.BOT_SCOUT, routineId).providers.isNotEmpty())
        assertTrue(client.botRoutineModelRuns(AidenDemoIds.BOT_SCOUT, routineId).isNotEmpty())
        assertFalse(client.botRoutineResumeStatus(AidenDemoIds.BOT_SCOUT).requiresUnknownCostAcknowledgement)
        assertTrue(client.botRoutineNotifications().notifications.isNotEmpty())
        assertTrue(client.botRoutineSuggestions(AidenDemoIds.BOT_SCOUT).suggestions.isEmpty())

        val tasksProgress = client.chatTasks(AidenDemoIds.CHAT_STUDIO_1)
        assertEquals(AidenDemoIds.CHAT_STUDIO_1, tasksProgress.chatId)
        val roster = client.chatAgents(AidenDemoIds.CHAT_STUDIO_1)
        assertEquals(AidenDemoIds.CHAT_STUDIO_1, roster.chatId)
        assertTrue(client.chatSkills(AidenDemoIds.CHAT_STUDIO_1).skills.isNotEmpty())

        val review = client.gitReview(AidenDemoIds.WORKSPACE_APP)
        assertEquals("feature/mobile", review.review?.branch)
        assertTrue(client.gitBranches(AidenDemoIds.WORKSPACE_APP).branches?.branches?.contains("main") == true)
        val firstFile = review.review!!.files.first()
        assertTrue(client.gitDiff(AidenDemoIds.WORKSPACE_APP, review.snapshotId!!, firstFile.id).diff?.diff?.contains("@@") == true)
        assertTrue(client.gitPushCapability(AidenDemoIds.WORKSPACE_APP).pushCapability?.allowed == true)
        assertTrue(client.gitWorktrees(AidenDemoIds.WORKSPACE_APP).worktrees?.worktrees?.isNotEmpty() == true)
        assertTrue(client.compareGit(AidenDemoIds.WORKSPACE_APP, "main").comparison?.files?.isNotEmpty() == true)

        val fileIndex = client.workspaceFiles(AidenDemoIds.WORKSPACE_APP)
        assertTrue(fileIndex.entries.any { it.displayPath == "README.md" })
        val rootPage = client.workspaceFilePage(AidenDemoIds.WORKSPACE_APP)
        assertTrue(rootPage.entries.any { it.displayPath == "README.md" })
        val readme = rootPage.entries.first { it.displayPath == "README.md" }
        val doc = client.workspaceFile(AidenDemoIds.WORKSPACE_APP, readme.id)
        assertTrue(doc.content.contains("# Aiden Agent"))
        assertEquals(doc.content, client.workspaceLinkedFile(AidenDemoIds.WORKSPACE_APP, "./README.md").content)

        assertTrue(client.approvalMode().mode.wire == "ask")
        assertTrue(client.approvalRules().rows.isNotEmpty())
        assertTrue(client.approvalRulePicker().isNotEmpty())
        assertTrue(client.readAloudStatus().enabled)
        assertTrue(client.speechStatus().engine.ready)
        assertTrue(client.speechStatus().models.isNotEmpty())
    }

    @Test
    fun focusedScenariosServePromptCardsVisualsSliderRev71AndBotUx() = runBlocking {
        val (inboxBootstrap, inboxClient) = session(AidenDemoScenario.INBOX_PROMPTS)
        health(inboxBootstrap, inboxClient)
        val inboxPage = inboxClient.chatSummaryPage()
        assertTrue(inboxPage.summaries.any { it.id == AidenDemoIds.CHAT_STUDIO_7 && it.doneAt != null })
        val prompt = inboxClient.currentRunPendingPrompt(AidenDemoIds.CHAT_STUDIO_1)
        assertEquals("needs_approval", prompt.state)
        assertEquals(1, prompt.approvals.size)
        assertEquals("npm run test:remote", prompt.approvals.first().summary)
        assertNotNull(prompt.approvals.first().card)
        val runEvents = withTimeout(4_000) {
            inboxClient.currentRunEvents(AidenDemoIds.CHAT_STUDIO_1).take(3).toList()
        }
        assertEquals(3, runEvents.size)
        assertTrue(runEvents.last().kind is AidenRemoteRunEvent.Kind.ApprovalRequired)
        val runApprovalResult = inboxClient.respondToRunApproval(
            AidenDemoIds.INBOX_APPROVAL_RUN,
            AidenDemoIds.INBOX_APPROVAL_ID,
            AidenApprovalDecision.ALLOW,
            AidenApprovalScope.ONCE
        )
        assertEquals(AidenApprovalDecision.ALLOW, runApprovalResult.decision)
        assertNull(inboxClient.currentRunPendingPrompt(AidenDemoIds.CHAT_STUDIO_1).runId)

        val question = inboxClient.currentRunPendingPrompt(AidenDemoIds.CHAT_STUDIO_3)
        assertEquals("needs_input", question.state)
        assertEquals(1, question.questions.size)
        val questionEvents = withTimeout(4_000) {
            inboxClient.currentRunEvents(AidenDemoIds.CHAT_STUDIO_3).take(3).toList()
        }
        assertTrue(questionEvents.last().kind is AidenRemoteRunEvent.Kind.QuestionRequired)
        val questionResult = inboxClient.respondToRunQuestion(
            AidenDemoIds.INBOX_QUESTION_RUN,
            AidenDemoIds.INBOX_QUESTION_PROMPT_ID,
            AidenQuestionRespondRequest(cancelled = false, answers = listOf(AidenQuestionAnswer.Option(0, "Window"))),
            UUID.randomUUID()
        )
        assertEquals("answered", questionResult.outcome)
        val afterPrompts = inboxClient.chatSummaryPage()
        assertEquals("idle", afterPrompts.summaries.first { it.id == AidenDemoIds.CHAT_STUDIO_1 }.rowStateWire)

        val (visualBootstrap, visualClient) = session(AidenDemoScenario.LIVE_VISUAL)
        health(visualBootstrap, visualClient)
        val visualChat = visualClient.chat(AidenDemoIds.CHAT_STUDIO_1)
        assertNotNull(visualChat.messages.last().visuals?.firstOrNull { it.id == AidenDemoIds.VISUAL_WEEKLY })
        assertTrue(
            visualClient.visualDocument(
                AidenDemoIds.CHAT_STUDIO_1,
                AidenDemoIds.VISUAL_WEEKLY,
                AidenVisualDocumentScheme.LIGHT,
                "aiden"
            ).contains("Upload retries this week")
        )

        val (sliderBootstrap, sliderClient) = session(AidenDemoScenario.AGENT_SLIDER)
        health(sliderBootstrap, sliderClient)
        val sliderCatalog = sliderClient.modelCatalog()
        val slider = requireNotNull(sliderCatalog.agentSlider)
        assertEquals("stop_balanced", slider.homeStopId)
        assertEquals(5, slider.stops.size)
        val turn = sliderClient.startTurn(
            AidenDemoIds.CHAT_STUDIO_1,
            AidenTurnStart(
                text = "Think harder about this.",
                providerId = "demo",
                modelId = "demo-large",
                thinkingLevel = "high"
            )
        )
        val events = sliderClient.streamEvents(turn.streamId).toList()
        assertEquals(4, events.size)
        assertTrue(events.last().terminal)
        assertTrue(sliderClient.chat(AidenDemoIds.CHAT_STUDIO_1).messages.any { it.text.contains("off the slider") || it.text.contains("stop") })

        val (revBootstrap, revClient) = session(AidenDemoScenario.REV71)
        health(revBootstrap, revClient)
        val revArtifacts = revClient.workspaceArtifacts(AidenDemoIds.WORKSPACE_NOTES)
        assertEquals("Reading list", revArtifacts.artifacts.single().title)
        val revKeepAwake = revClient.keepAwake()
        assertTrue(revKeepAwake.enabled)
        assertTrue(revKeepAwake.active == true)
        val revSpending = revClient.botSpending()
        assertTrue(revSpending.bots.any { it.limitUsd != null })
        assertTrue(revClient.usage("month").range == "month")
        val relaySession = revClient.botSession(AidenDemoIds.BOT_RELAY)
        assertTrue(relaySession.entries.any { entry ->
            entry is sbtbiswas.AidenOnTheGo.models.AidenBotSessionEntry.MemoryUpdate && entry.text == "No deploys after 5 PM"
        })

        val (uxBootstrap, uxClient) = session(AidenDemoScenario.BOT_UX)
        health(uxBootstrap, uxClient)
        val scoutDetail = uxClient.bot(AidenDemoIds.BOT_SCOUT)
        assertNotNull(scoutDetail.botMessaging)
        val scoutSession = uxClient.botSession(AidenDemoIds.BOT_SCOUT)
        assertNotNull(scoutSession.approval)
        assertTrue(scoutSession.entries.any { it is sbtbiswas.AidenOnTheGo.models.AidenBotSettingsChangeEntry })
        assertTrue(scoutSession.entries.any { it is sbtbiswas.AidenOnTheGo.models.AidenBotSkillProposalEntry })
        assertTrue(scoutSession.entries.any { it is sbtbiswas.AidenOnTheGo.models.AidenBotLessonEntry })
        assertTrue(scoutSession.entries.any { it is sbtbiswas.AidenOnTheGo.models.AidenBotSessionEntry.RoutineProposal })
        val firstBotEvent = withTimeout(4_000) { uxClient.botSessionEvents(AidenDemoIds.BOT_SCOUT).first() }
        assertEquals(
            AidenDemoIds.BOT_SCOUT,
            firstBotEvent.botId
        )
        val relay = uxClient.botSession(AidenDemoIds.BOT_RELAY)
        assertNotNull(relay.plan)
        assertEquals("active", relay.plan?.status?.name?.lowercase())

        val liveSession = AidenDemoBootstrap.start(AidenDemoLaunch(AidenDemoScenario.LIVE_VOICE), FIXED_NOW)
        val liveInstall = liveSession.installation()!!
        assertTrue(liveInstall.deviceCapabilities.any { it.rawValue == "live:voice" })
        val liveHttp = OkHttpClient.Builder().addInterceptor(liveSession.interceptor).build()
        val jsonParser = Json { ignoreUnknownKeys = true }
        val liveStatusBody = liveHttp.newCall(
            Request.Builder().url("${liveInstall.endpoint}/live").get().build()
        ).execute().use { response ->
            assertEquals(200, response.code)
            jsonParser.parseToJsonElement(response.body?.string().orEmpty()).jsonObject
        }
        val liveStatus = AidenLiveVoiceWire.status(liveStatusBody)
        assertTrue(liveStatus is sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceStatus.Available)
        val liveStartBody = liveHttp.newCall(
            Request.Builder()
                .url("${liveInstall.endpoint}/live/sessions")
                .post("{}".toRequestBody("application/json".toMediaType()))
                .build()
        ).execute().use { response ->
            assertEquals(201, response.code)
            jsonParser.parseToJsonElement(response.body?.string().orEmpty()).jsonObject
        }
        val liveCall = AidenLiveVoiceWire.start(liveStartBody)
        assertEquals(AidenDemoIds.LIVE_VOICE_SESSION_ID, liveCall.sessionId)
        assertTrue(liveCall.camera)

        val sent = uxClient.sendBotMessage(
            AidenDemoIds.BOT_SCOUT,
            "What should I focus on today?",
            UUID.randomUUID()
        )
        assertFalse(sent.deduped)
        val afterSend = uxClient.botSession(AidenDemoIds.BOT_SCOUT)
        assertTrue(afterSend.entries.any { it is sbtbiswas.AidenOnTheGo.models.AidenBotSessionEntry.Message && it.text.contains("focus on today") })

        val memory = uxClient.botMemory(AidenDemoIds.BOT_SCOUT)
        val firstMemory = memory.memory.entries.first()
        val edited = uxClient.editBotMemory(
            AidenDemoIds.BOT_SCOUT,
            AidenBotMemoryEdit.Replace(AidenBotMemoryTarget.MEMORY, firstMemory.id, "Weekly meal plan is vegetarian except Sundays."),
            UUID.randomUUID()
        )
        assertTrue(edited.memory.entries.any { it.text.endsWith("Sundays.") })
        assertFalse(uxClient.botMemory(AidenDemoIds.BOT_SCOUT).memory.entries.any { it.id == firstMemory.id && it.text == firstMemory.text })

        val openWork = uxClient.botOpenWork(AidenDemoIds.BOT_SCOUT)
        val firstItem = openWork.items.first()
        val evidence = uxClient.botOpenWorkEvidence(
            AidenDemoIds.BOT_SCOUT,
            firstItem.id,
            AidenOpenWorkEvidenceKind.SOURCE
        )
        assertEquals(firstItem.id, evidence.itemId)

        val watches = uxClient.botWatches(AidenDemoIds.BOT_SCOUT)
        val watch = watches.watches.first()
        val sources = uxClient.botWatchSources(AidenDemoIds.BOT_SCOUT)
        assertTrue(sources.choices.isNotEmpty())
        val testResult = uxClient.testBotWatch(
            AidenDemoIds.BOT_SCOUT,
            sbtbiswas.AidenOnTheGo.models.AidenBotWatchTestRequest(
                id = watch.id,
                expectedRevision = watch.revision
            )
        )
        assertEquals(2, testResult.itemCount)

        val peers = uxClient.botPeers(AidenDemoIds.BOT_SCOUT)
        assertTrue(peers.pairs.isNotEmpty())
        val catalog = uxClient.botPeerCatalog(AidenDemoIds.BOT_SCOUT)
        assertTrue(catalog.bots.isNotEmpty())
        val exchanges = uxClient.botPeerExchanges(AidenDemoIds.BOT_SCOUT)
        val exchange = exchanges.exchanges.first()
        assertEquals(exchange.id, uxClient.botPeerExchange(AidenDemoIds.BOT_SCOUT, exchange.id).id)
        assertEquals(exchange.id, uxClient.botPeerEvidence(AidenDemoIds.BOT_SCOUT, uxClient.botPeerExchange(AidenDemoIds.BOT_SCOUT, exchange.id), AidenOpenWorkEvidenceKind.SOURCE).exchangeId)

        val botApprovalResult = uxClient.respondToApproval(AidenDemoIds.BOT_APPROVAL_WAIT_ID, AidenApprovalDecision.ALLOW)
        assertEquals(AidenApprovalDecision.ALLOW, botApprovalResult.decision)
        assertNull(uxClient.botSession(AidenDemoIds.BOT_SCOUT).approval)

        assertEquals(
            "applied",
            uxClient.respondToBotSettingsChange(
                AidenDemoIds.BOT_SCOUT,
                "change_demo_held",
                AidenBotSettingsChangeDecision.APPLY
            ).status.name.lowercase()
        )
        assertEquals(
            "added",
            uxClient.respondToBotSkillProposal(
                AidenDemoIds.BOT_SCOUT,
                "8d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a62",
                AidenBotSkillProposalDecision.ADD
            ).status.name.lowercase()
        )
        assertEquals(
            "active",
            uxClient.respondToBotLesson(
                AidenDemoIds.BOT_SCOUT,
                "lesson_demo_1",
                AidenBotLessonDecision.KEEP
            ).status.name.lowercase()
        )
        assertTrue(uxClient.undoBotLearning(AidenDemoIds.BOT_SCOUT, "learning_demo_1").undone)
        val plan = uxClient.botSession(AidenDemoIds.BOT_RELAY).plan!!
        val planResult = uxClient.respondBotPlan(
            AidenDemoIds.BOT_RELAY,
            plan.planId,
            AidenBotPlanRespondRequest(AidenBotPlanDecision.STOP),
            UUID.randomUUID()
        )
        assertEquals("stopped", planResult.status.name.lowercase())
    }

    @Test
    fun mutationsRenameTriageScheduleAndEphemeralStoreStayIsolated() = runBlocking {
        val (bootstrap, client) = session(AidenDemoScenario.FULL)
        health(bootstrap, client)
        val workspace = client.workspaces().first { it.id == AidenDemoIds.WORKSPACE_APP }
        val renamed = client.updateWorkspace(
            workspace.id,
            workspace.revision,
            AidenWorkspacePatch(name = "Aiden Agent Demo", permission = AidenWorkspacePermission.FULL, memoryEnabled = false)
        )
        assertEquals("Aiden Agent Demo", renamed.name)
        assertEquals(AidenWorkspacePermission.FULL, renamed.permission)

        val page = client.chatSummaryPage()
        val failedRow = page.summaries.first { it.id == AidenDemoIds.CHAT_STUDIO_4 }
        val triage = client.setChatTriage(failedRow.id, AidenChatTriageChange(pinned = true), failedRow.triageRevision)
        assertNotNull(triage.pinnedAt)
        val after = client.chatSummaryPage().summaries.first { it.id == failedRow.id }
        assertEquals(1, after.triageRevision)

        val install = client.bot(AidenDemoIds.BOT_SCOUT)
        val newName = client.updateBotIdentity(
            AidenDemoIds.BOT_SCOUT,
            install.revision,
            sbtbiswas.AidenOnTheGo.models.AidenBotIdentityPatch(name = "Scout Prime")
        )
        assertEquals("Scout Prime", newName.name)

        val tempParent = Files.createTempDirectory("aiden-demo-test-parent").toFile()
        val store = bootstrap.session.ephemeralInstallationStore(tempParent)
        assertTrue(store.installations.value.isNotEmpty())
        assertEquals("studio", store.activeInstallationId.value)
        assertTrue(File(tempParent, "aiden-demo-full/installations.json").isFile)
        assertFalse(File(tempParent, "installations.json").exists())
        assertNotNull(store.getCredential(store.installations.value.first()))
        tempParent.deleteRecursively()
        Unit
    }

    @Test
    fun appLikeCoordinatorNegotiationAndClientSelectionWork() = runBlocking {
        val session = AidenDemoBootstrap.start(AidenDemoLaunch(AidenDemoScenario.FULL), FIXED_NOW)
        val studio = session.installation(AidenDemoIds.STUDIO)!!
        assertEquals("Studio Mac", studio.name)
        assertEquals("https://demo-studio.aiden.local/api/aiden/v1", studio.endpoint)
        val client = session.client(AidenDemoIds.LAPTOP)!!
        assertEquals("MacBook Pro", client.server().name)
        // The server advertises Bash-compatible capabilities and the phone's update route answers.
        val updated = session.client(AidenDemoIds.STUDIO)!!.updateDeviceCapabilities(
            listOf(AidenRemoteCapability.BOT_CARDS, AidenRemoteCapability.APPROVAL_PLAIN_WORDS)
        )
        assertTrue(updated.contains(AidenRemoteCapability.BOT_CARDS))
        assertEquals("Aiden Agent", client.workspaces().first { it.id == AidenDemoIds.WORKSPACE_APP }.name)
        val temp = Files.createTempDirectory("aiden-demo-store").toFile()
        val store = session.ephemeralInstallationStore(temp)
        assertEquals(2, store.installations.value.size)
        assertEquals("studio", store.activeInstallationId.value)
        temp.deleteRecursively()
        Unit
    }

    private companion object {
        val FIXED_NOW: Instant = Instant.parse("2026-11-24T12:00:00.000Z")
    }
}
