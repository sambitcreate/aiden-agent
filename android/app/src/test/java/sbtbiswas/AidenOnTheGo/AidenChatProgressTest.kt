package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.encodeToString
import sbtbiswas.AidenOnTheGo.models.AidenAgentNavigation
import sbtbiswas.AidenOnTheGo.models.AidenAgentNavigationScope
import sbtbiswas.AidenOnTheGo.models.AidenChatAgent
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentAcceptanceStatus
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentEffort
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentWatchdogStatus
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentWorkflowIsolation
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentWorkflowLaneStatus
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentExecution
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentMilestone
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentQuestionKind
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentState
import java.time.Instant
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.chat.AidenTaskStepBar
import sbtbiswas.AidenOnTheGo.features.chat.AidenTaskStepTone
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentRole
import sbtbiswas.AidenOnTheGo.models.AidenChatAgentWorktreeDisposition
import sbtbiswas.AidenOnTheGo.models.AidenChatProgressCodec
import sbtbiswas.AidenOnTheGo.models.AidenChatTaskStatus
import sbtbiswas.AidenOnTheGo.models.AidenProgressFencing
import sbtbiswas.AidenOnTheGo.networking.AidenSSEParser
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException

class AidenChatProgressTest {
    private val json = Json { ignoreUnknownKeys = false }

    private val navigationScope = AidenAgentNavigationScope("mac-a", "device-a", "chat-a", "epoch-a", "turn-a")

    private fun navigationAgent(id: String, parent: String? = null) = AidenChatAgent(
        agentId = id, parentAgentId = parent, depth = if (parent == null) 1 else 2,
        revision = 1, role = AidenChatAgentRole.SCOUT, label = id, taskPreview = "Inspect workspace",
        state = AidenChatAgentState.RUNNING, startedAt = Instant.parse("2026-10-05T12:00:00Z"),
        updatedAt = Instant.parse("2026-10-05T12:00:00Z"), modelId = "model-a", turns = 1, tools = 0, tokens = 10
    )

    @Test
    fun taskStepBarGivesShortPlansOneSegmentPerVisibleStep() {
        val statuses = listOf(
            AidenChatTaskStatus.COMPLETED,
            AidenChatTaskStatus.DELETED,
            AidenChatTaskStatus.IN_PROGRESS,
            AidenChatTaskStatus.PENDING
        )
        assertEquals(
            listOf(AidenTaskStepTone.DONE, AidenTaskStepTone.ACTIVE, AidenTaskStepTone.PENDING),
            AidenTaskStepBar.segments(statuses)
        )
        assertEquals(1f / 3f, AidenTaskStepBar.completedFraction(statuses), 0.0001f)
        assertTrue(AidenTaskStepBar.segments(listOf(AidenChatTaskStatus.DELETED)).isEmpty())
        assertEquals(0f, AidenTaskStepBar.completedFraction(emptyList()), 0f)
    }

    @Test
    fun taskStepBarFoldsLongPlansIntoBoundedBucketsThatKeepTheActiveStep() {
        val statuses = List(30) { index ->
            when {
                index < 17 -> AidenChatTaskStatus.COMPLETED
                index == 17 -> AidenChatTaskStatus.IN_PROGRESS
                else -> AidenChatTaskStatus.PENDING
            }
        }
        val segments = AidenTaskStepBar.segments(statuses, maxSegments = 10)
        assertEquals(10, segments.size)
        // Buckets of three: steps 0-14 done, 15-17 holds the active step, 18-29 pending.
        assertEquals(List(5) { AidenTaskStepTone.DONE }, segments.subList(0, 5))
        assertEquals(AidenTaskStepTone.ACTIVE, segments[5])
        assertEquals(List(4) { AidenTaskStepTone.PENDING }, segments.subList(6, 10))
        assertEquals(1, segments.count { it == AidenTaskStepTone.ACTIVE })
    }

    @Test
    fun agentNavigationDirectChildEntryBackAndParentLink() {
        val agents = listOf(navigationAgent("root"), navigationAgent("child", "root"),
            navigationAgent("leaf", "child"), navigationAgent("sibling", "root"))
        var navigation = AidenAgentNavigation(navigationScope).open("leaf", agents)
        assertEquals(listOf("root", "child", "leaf"), navigation.path)
        navigation = requireNotNull(navigation.back())
        assertEquals(listOf("root", "child"), navigation.path)
        navigation = navigation.open("root", agents)
        assertEquals(listOf("root"), navigation.path)
        navigation = requireNotNull(navigation.back())
        assertEquals(emptyList<String>(), navigation.path)
        assertNull(navigation.back())
        assertEquals(listOf("child", "sibling"), AidenAgentNavigation.children("root", agents).map { it.agentId })
        assertEquals(emptyList<AidenChatAgent>(), AidenAgentNavigation.children("missing", agents))
    }

    @Test
    fun agentNavigationHandlesMissingParentsCyclesAndExcessiveDepth() {
        val orphan = navigationAgent("orphan", "missing")
        assertEquals(listOf("orphan"), AidenAgentNavigation.ancestorPath("orphan", listOf(orphan)))
        assertEquals(emptyList<String>(), AidenAgentNavigation.ancestorPath("missing", listOf(orphan)))
        val cycle = listOf(navigationAgent("a", "b"), navigationAgent("b", "a"))
        assertEquals(listOf("a"), AidenAgentNavigation.ancestorPath("a", cycle))
        val chain = (0 until 20).map { navigationAgent("node-$it", if (it == 0) null else "node-${it - 1}") }
        val path = AidenAgentNavigation.ancestorPath("node-19", chain)
        assertEquals(16, path.size)
        assertEquals("node-4", path.first())
        assertEquals("node-19", path.last())
    }

    @Test
    fun agentNavigationPopsToSurvivingAncestorAndIgnoresStaleClick() {
        val root = navigationAgent("root")
        val child = navigationAgent("child", "root")
        val leaf = navigationAgent("leaf", "child")
        var navigation = AidenAgentNavigation(navigationScope).open("leaf", listOf(root, child, leaf))
        navigation = navigation.open("gone", listOf(root, child, leaf))
        assertEquals(listOf("root", "child", "leaf"), navigation.path)
        navigation = navigation.reconcile(navigationScope, listOf(root, leaf))
        assertEquals(listOf("root"), navigation.path)
        assertEquals(emptyList<String>(), navigation.reconcile(navigationScope, emptyList()).path)
    }

    @Test
    fun agentNavigationRestorationIsFencedByEveryScopeComponent() {
        val agents = listOf(navigationAgent("root"), navigationAgent("child", "root"))
        val navigation = AidenAgentNavigation(navigationScope).open("child", agents)
        val restored = json.decodeFromString<AidenAgentNavigation>(json.encodeToString(navigation))
            .reconcile(navigationScope, agents)
        assertEquals(listOf("root", "child"), restored.path)
        val differentScopes = listOf(
            navigationScope.copy(instanceId = "mac-b"), navigationScope.copy(deviceId = "device-b"),
            navigationScope.copy(chatId = "chat-b"), navigationScope.copy(epoch = "epoch-b"),
            navigationScope.copy(turnId = "turn-b"), navigationScope.copy(turnId = null)
        )
        for (scope in differentScopes) {
            val candidate = restored.reconcile(scope, agents)
            assertEquals(emptyList<String>(), candidate.path)
            assertEquals(scope, candidate.scope)
        }
    }

    @Test
    fun agentNavigationReparentingRebuildsAncestryWithoutStaleDetails() {
        val roots = listOf(navigationAgent("old-root"), navigationAgent("new-root"))
        val navigation = AidenAgentNavigation(navigationScope).open("child", roots + navigationAgent("child", "old-root"))
        assertEquals(listOf("new-root", "child"), navigation.reconcile(
            navigationScope, roots + navigationAgent("child", "new-root")
        ).path)
    }

    private fun textEventFrame(sequence: Int, lineEnding: String = "\n"): String = listOf(
        "id: $sequence",
        "event: text_delta",
        """data: {"protocolVersion":1,"streamId":"stream_test","sequence":$sequence,"timestamp":"2026-09-19T00:00:00Z","type":"text_delta","terminal":false,"payload":{"text":"Hello"}}"""
    ).joinToString(lineEnding)

    @Test
    fun sseEofDiscardsPendingFrameAndResetsParser() {
        val parser = AidenSSEParser()
        textEventFrame(1).lines().forEach { assertNull(parser.consume(it)) }
        assertNull(parser.finish())
        assertNull(parser.finish())
        assertNull(parser.consume(""))

        // A discarded frame must not leak its data or metadata into the next one.
        textEventFrame(2).lines().forEach { assertNull(parser.consume(it)) }
        assertEquals(2, parser.consume("")?.sequence)
        assertNull(parser.finish())
    }

    @Test
    fun sseStreamRequiresBlankLineBeforeEofForEveryLineEnding() = runTest {
        for (lineEnding in listOf("\n", "\r\n", "\r")) {
            val frame = textEventFrame(1, lineEnding)
            for (suffix in listOf("", lineEnding)) {
                val events = AidenSSEParser.parseStream(
                    (frame + suffix).byteInputStream(), expectedStreamId = "stream_test"
                ).toList()
                assertTrue("EOF must not dispatch an unterminated frame", events.isEmpty())
            }
            val events = AidenSSEParser.parseStream(
                (frame + lineEnding + lineEnding).byteInputStream(), expectedStreamId = "stream_test"
            ).toList()
            assertEquals(listOf(1), events.map { it.sequence })
        }
    }

    @Test
    fun sseTruncatedTailDoesNotAdvanceReplayCursor() = runTest {
        val events = AidenSSEParser.parseStream(
            (textEventFrame(1) + "\n\n" + textEventFrame(2) + "\n").byteInputStream(),
            expectedStreamId = "stream_test"
        ).toList()
        assertEquals(listOf(1), events.map { it.sequence })

        val replay = AidenSSEParser.parseStream(
            (textEventFrame(1) + "\n\n" + textEventFrame(2) + "\n\n").byteInputStream(),
            expectedStreamId = "stream_test", startSequence = events.last().sequence
        ).toList()
        assertEquals(listOf(2), replay.map { it.sequence })
    }

    @Test
    fun sseEofDiscardsPartialHeadersAndJsonWithoutDecoding() = runTest {
        for (tail in listOf("id: 1\n", "id: 1\nevent: text_delta\n", "id: 1\ndata: {\n")) {
            assertTrue(AidenSSEParser.parseStream(tail.byteInputStream()).toList().isEmpty())
        }
        // Malformed complete frames must still fail validation.
        assertThrows(AidenRemoteContractException.InvalidJson::class.java) {
            val parser = AidenSSEParser()
            parser.consume("id: 1")
            parser.consume("data: {")
            parser.consume("")
        }
    }

    @Test
    fun progressSseStreamAlsoDiscardsUnterminatedSnapshot() = runTest {
        val event = fixtureRoot().getValue("chatProgressEvents").jsonArray.first().jsonObject
        val frame = "id: ${event.getValue("sequence")}\nevent: task_update\ndata: $event\n"
        val truncated = AidenSSEParser.parseStream(
            frame.byteInputStream(), expectedStreamId = "chat_fixture_01",
            expectedChannel = AidenSSEParser.ExpectedChannel.CHAT_PROGRESS
        ).toList()
        assertTrue(truncated.isEmpty())
        val complete = AidenSSEParser.parseStream(
            (frame + "\n").byteInputStream(), expectedStreamId = "chat_fixture_01",
            expectedChannel = AidenSSEParser.ExpectedChannel.CHAT_PROGRESS
        ).toList()
        assertEquals(3, complete.single().payload?.taskProgress?.tasks?.size)
    }

    private fun fixtureRoot(): JsonObject {
        val stream = javaClass.classLoader?.getResourceAsStream("contract.json")
            ?: error("contract.json resource not found")
        return stream.bufferedReader().use { json.parseToJsonElement(it.readText()).jsonObject }
    }

    @Test
    fun canonicalTaskAndAgentSnapshotsDecodeWithFullBounds() {
        val root = fixtureRoot()
        val tasks = AidenChatProgressCodec.parseTaskProgress(root.getValue("taskProgress"))
        val agents = AidenChatProgressCodec.parseAgentRoster(root.getValue("agentRoster"))

        assertEquals(3, tasks.tasks.size)
        assertEquals(AidenChatTaskStatus.IN_PROGRESS, tasks.tasks[1].status)
        assertEquals(2, agents.agents.size)
        assertEquals(AidenChatAgentRole.IMPLEMENTER, agents.agents.first().role)
        assertEquals(2, agents.agents[1].depth)
        assertEquals(2, agents.previousTurns.size)
        assertNull(agents.agents.first().worktree)
    }

    @Test
    fun agentWorktreesDecodeSharedFixtureAndRejectUnsafeFields() {
        val section = fixtureRoot().getValue("agentWorktrees").jsonObject
        assertEquals("agents:worktrees", section.getValue("capability").jsonPrimitive.content)
        val rosterJson = section.getValue("agentRoster").jsonObject
        val roster = AidenChatProgressCodec.parseAgentRoster(rosterJson)
        val worktree = requireNotNull(roster.agents.single().worktree)
        assertEquals("aiden/subagent-wt-01", worktree.branch)
        assertEquals(AidenChatAgentWorktreeDisposition.RETAINED_DIRTY, worktree.disposition)
        assertEquals(2L, worktree.changedFileCount)
        assertEquals(1L, worktree.aheadCommitCount)
        assertEquals(listOf("src/alpha.ts", "src/beta.ts"), worktree.changedFiles)
        assertFalse(worktree.truncated)

        val agentObj = rosterJson.getValue("agents").jsonArray.single().jsonObject
        val wtObj = agentObj.getValue("worktree").jsonObject
        val badWorktrees = listOf(
            buildJsonObject { wtObj.forEach { (k, v) -> put(k, v) }; put("branch", "-flag") },
            buildJsonObject { wtObj.forEach { (k, v) -> put(k, v) }; put("changedFiles", buildJsonArray { add(JsonPrimitive("/etc/passwd")) }) },
            buildJsonObject { wtObj.forEach { (k, v) -> put(k, v) }; put("changedFiles", buildJsonArray { add(JsonPrimitive("../escape.ts")) }) },
            buildJsonObject { wtObj.forEach { (k, v) -> put(k, v) }; put("worktreePath", "/tmp/host") },
            buildJsonObject { wtObj.forEach { (k, v) -> put(k, v) }; put("changedFileCount", 5); put("truncated", false) },
        )
        for (bad in badWorktrees) {
            val mutated = buildJsonObject {
                rosterJson.forEach { (k, v) -> put(k, v) }
                put("agents", buildJsonArray {
                    add(buildJsonObject {
                        agentObj.forEach { (k, v) -> put(k, v) }
                        put("worktree", bad)
                    })
                })
            }
            assertThrows(AidenRemoteContractException::class.java) {
                AidenChatProgressCodec.parseAgentRoster(mutated)
            }
        }
    }

    @Test
    fun agentBackgroundDecodesSharedFixtureAndRejectsInvalidExecution() {
        val section = fixtureRoot().getValue("agentBackground").jsonObject
        assertEquals("agents:background-v1", section.getValue("capability").jsonPrimitive.content)
        val rosterJson = section.getValue("agentRoster").jsonObject
        val roster = AidenChatProgressCodec.parseAgentRoster(rosterJson)
        val agent = roster.agents.single()
        assertEquals(AidenChatAgentExecution.BACKGROUND, agent.execution)
        assertEquals(AidenChatAgentState.RUNNING, agent.state)

        val agentObj = rosterJson.getValue("agents").jsonArray.single().jsonObject
        val mutated = buildJsonObject {
            rosterJson.forEach { (k, v) -> put(k, v) }
            put("agents", buildJsonArray {
                add(buildJsonObject {
                    agentObj.forEach { (k, v) -> put(k, v) }
                    put("execution", "detached")
                })
            })
        }
        assertThrows(AidenRemoteContractException::class.java) {
            AidenChatProgressCodec.parseAgentRoster(mutated)
        }
    }

    @Test
    fun agentControlDecodesSharedFixture() {
        val section = fixtureRoot().getValue("agentControl").jsonObject
        assertEquals("agents:control-v1", section.getValue("capability").jsonPrimitive.content)
        assertEquals(
            "Focus on the migration tests first.",
            section.getValue("steerRequest").jsonObject.getValue("instruction").jsonPrimitive.content
        )
        assertEquals(
            true,
            section.getValue("discardWorktreeRequest").jsonObject.getValue("confirmed").jsonPrimitive.content.toBooleanStrict()
        )
        val roster = AidenChatProgressCodec.parseAgentRoster(section.getValue("agentRoster").jsonObject)
        assertEquals(AidenChatAgentExecution.BACKGROUND, roster.agents.single().execution)
    }

    @Test
    fun agentQuestionsDecodesSharedFixture() {
        val section = fixtureRoot().getValue("agentQuestions").jsonObject
        assertEquals("agents:questions-v1", section.getValue("capability").jsonPrimitive.content)
        assertEquals(
            "Use the staging migration path.",
            section.getValue("answerRequest").jsonObject.getValue("reply").jsonPrimitive.content
        )
        val roster = AidenChatProgressCodec.parseAgentRoster(section.getValue("agentRoster").jsonObject)
        val pending = requireNotNull(roster.agents.single().pendingQuestion)
        assertEquals("question_fixture_01", pending.questionId)
        assertEquals(AidenChatAgentQuestionKind.INTERVIEW_REQUEST, pending.kind)
        assertEquals(2, pending.options?.size)
    }

    @Test
    fun implementerAgentRoleDecodesFromMacRoster() {
        val base = fixtureRoot().getValue("agentRoster").jsonObject
        val agents = base.getValue("agents").jsonArray
        val first = agents.first().jsonObject
        val implementer = buildJsonObject {
            first.forEach { (key, value) -> put(key, value) }
            put("role", "implementer")
        }
        val roster = buildJsonObject {
            base.forEach { (key, value) -> put(key, value) }
            put("agents", buildJsonArray {
                add(implementer)
                add(agents[1])
            })
        }
        assertEquals(
            AidenChatAgentRole.IMPLEMENTER,
            AidenChatProgressCodec.parseAgentRoster(roster).agents.first().role
        )
    }

    @Test
    fun agentRosterRetainsBoundedOpaquePreviousTurnReferences() {
        val base = fixtureRoot().getValue("agentRoster").jsonObject
        val withHistory = buildJsonObject {
            base.forEach { (key, value) -> put(key, value) }
            put("previousTurns", buildJsonArray {
                add(buildJsonObject {
                    put("turnId", "turn_fixture_previous")
                    put("startedAt", "2026-08-18T18:01:09Z")
                })
            })
        }

        val roster = AidenChatProgressCodec.parseAgentRoster(withHistory)

        assertEquals("turn_fixture_previous", roster.previousTurns.single().turnId)
        assertEquals(1, roster.previousTurns.size)
    }

    @Test
    fun agentRosterRejectsCurrentTurnInPreviousTurnReferences() {
        val base = fixtureRoot().getValue("agentRoster").jsonObject
        val withCurrentTurn = buildJsonObject {
            base.forEach { (key, value) -> put(key, value) }
            put("previousTurns", buildJsonArray {
                add(buildJsonObject {
                    put("turnId", "turn_fixture_01")
                    put("startedAt", "2026-08-18T18:01:09Z")
                })
            })
        }

        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseAgentRoster(withCurrentTurn)
        }
    }

    @Test
    fun progressSsePayloadIsDirectSnapshotAndUsesStandaloneStreamIdentity() {
        val root = fixtureRoot()
        val event = root.getValue("chatProgressEvents").jsonArray.first()
        val encoded = json.encodeToString(kotlinx.serialization.json.JsonElement.serializer(), event)
        val parsed = AidenSSEParser.decodeStreamEvent(encoded.toByteArray())

        assertEquals("chat_fixture_01", parsed.streamId)
        assertTrue(parsed.payload?.taskProgress != null)
        assertEquals(3, parsed.payload?.taskProgress?.tasks?.size)
    }

    @Test
    fun unknownAndPrivateProgressFieldsAreRejected() {
        val root = fixtureRoot().getValue("taskProgress").jsonObject.toMutableMap()
        root["privateRunId"] = JsonPrimitive("run_private")
        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseTaskProgress(JsonObject(root))
        }
    }

    @Test
    fun taskSnapshotRejectsMultipleActiveTasks() {
        val base = buildJsonObject {
            put("version", 1)
            put("chatId", "chat_test")
            put("availability", "ready")
            put("epoch", "epoch_test")
            put("revision", 1)
            put("updatedAt", "2026-08-18T19:01:09Z")
            put("tasks", kotlinx.serialization.json.buildJsonArray {
                add(buildJsonObject {
                    put("id", 1)
                    put("subject", "One")
                    put("status", "in_progress")
                    put("blockedBy", kotlinx.serialization.json.buildJsonArray { add(JsonPrimitive(2)) })
                })
                add(buildJsonObject {
                    put("id", 2)
                    put("subject", "Two")
                    put("status", "in_progress")
                    put("blockedBy", kotlinx.serialization.json.buildJsonArray { add(JsonPrimitive(1)) })
                })
            })
        }
        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseTaskProgress(base)
        }
    }

    @Test
    fun taskSnapshotRejectsDependencyCycles() {
        val cycle = buildJsonObject {
            put("version", 1)
            put("chatId", "chat_test")
            put("availability", "ready")
            put("epoch", "epoch_test")
            put("revision", 1)
            put("updatedAt", "2026-08-18T19:01:09Z")
            put("tasks", kotlinx.serialization.json.buildJsonArray {
                add(buildJsonObject {
                    put("id", 1)
                    put("subject", "One")
                    put("status", "pending")
                    put("blockedBy", kotlinx.serialization.json.buildJsonArray { add(JsonPrimitive(2)) })
                })
                add(buildJsonObject {
                    put("id", 2)
                    put("subject", "Two")
                    put("status", "pending")
                    put("blockedBy", kotlinx.serialization.json.buildJsonArray { add(JsonPrimitive(1)) })
                })
            })
        }
        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseTaskProgress(cycle)
        }
    }

    @Test
    fun agentRosterRejectsOldestFirstPreviousTurns() {
        val base = fixtureRoot().getValue("agentRoster").jsonObject
        val oldestFirst = buildJsonObject {
            base.forEach { (key, value) -> put(key, value) }
            put("previousTurns", buildJsonArray {
                add(buildJsonObject {
                    put("turnId", "turn_fixture_older")
                    put("startedAt", "2026-08-18T18:00:00Z")
                })
                add(buildJsonObject {
                    put("turnId", "turn_fixture_newer")
                    put("startedAt", "2026-08-18T19:00:00Z")
                })
            })
        }
        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseAgentRoster(oldestFirst)
        }
    }

    @Test
    fun agentRosterAcceptsEqualPreviousTurnTimestamps() {
        // The contract orders previousTurns newest-first with non-increasing
        // timestamps; ties are valid and must not be rejected.
        val base = fixtureRoot().getValue("agentRoster").jsonObject
        val tied = buildJsonObject {
            base.forEach { (key, value) -> put(key, value) }
            put("previousTurns", buildJsonArray {
                add(buildJsonObject {
                    put("turnId", "turn_fixture_a")
                    put("startedAt", "2026-08-18T19:00:00Z")
                })
                add(buildJsonObject {
                    put("turnId", "turn_fixture_b")
                    put("startedAt", "2026-08-18T19:00:00Z")
                })
            })
        }
        val roster = AidenChatProgressCodec.parseAgentRoster(tied)
        assertEquals(2, roster.previousTurns.size)
    }

    @Test
    fun progressFencingOrdersRevisionsWithinOneEpoch() {
        assertTrue(AidenProgressFencing.accepts("epoch_a", 3, "epoch_a", 4))
        assertTrue(AidenProgressFencing.accepts("epoch_a", 3, "epoch_b", 1))
        assertTrue(AidenProgressFencing.accepts(null, 0, "epoch_a", 1))
        assertTrue(!AidenProgressFencing.accepts("epoch_a", 3, "epoch_a", 3))
        assertTrue(!AidenProgressFencing.accepts("epoch_a", 4, "epoch_a", 3))
    }

    @Test
    fun rosterKeysNeverConflateEpochAndTurnBoundaries() {
        assertTrue(
            AidenProgressFencing.rosterKey("a:b", "c") !=
                AidenProgressFencing.rosterKey("a", "b:c")
        )
        assertTrue(
            AidenProgressFencing.rosterKey("epoch_a", null) !=
                AidenProgressFencing.rosterKey("epoch_a", "turn_1")
        )
    }

    @Test
    fun retainedRosterSelectionIsScopedToCurrentEpoch() {
        val base = AidenChatProgressCodec.parseAgentRoster(fixtureRoot().getValue("agentRoster"))
        val old = base.copy(epoch = "epoch_old", turnId = "turn_shared")
        val current = base.copy(epoch = "epoch_current", turnId = "turn_shared")

        assertEquals(
            current,
            AidenProgressFencing.retainedRoster(
                listOf(old, current),
                currentEpoch = "epoch_current",
                turnId = "turn_shared"
            )
        )
        assertEquals(
            null,
            AidenProgressFencing.retainedRoster(
                listOf(old),
                currentEpoch = "epoch_current",
                turnId = "turn_shared"
            )
        )
    }

    @Test
    fun progressSseEventRejectsPayloadFromAnotherChat() {
        val mismatched = """
            {"protocolVersion":1,"streamId":"chat_a","sequence":1,"timestamp":"2026-08-24T00:00:00Z","type":"task_update","terminal":false,"payload":{"version":1,"chatId":"chat_b","availability":"ready","epoch":"epoch_progress","revision":1,"updatedAt":"2026-08-24T00:00:00Z","tasks":[]}}
        """.trimIndent()
        assertThrows(AidenRemoteContractException.InvalidStreamIdentity::class.java) {
            AidenSSEParser.decodeStreamEvent(mismatched.toByteArray())
        }
    }

    @Test
    fun sseEventWithoutTerminalBitFailsClosed() {
        val missingTerminal = """
            {"protocolVersion":1,"streamId":"stream_test","sequence":1,"timestamp":"2026-08-24T00:00:00Z","type":"text_delta","payload":{"text":"Hello"}}
        """.trimIndent()
        assertThrows(AidenRemoteContractException.InvalidJson::class.java) {
            AidenSSEParser.decodeStreamEvent(missingTerminal.toByteArray())
        }

        // An unknown event type must not silently default to nonterminal.
        val unknownWithoutTerminal = """
            {"protocolVersion":1,"streamId":"stream_test","sequence":1,"timestamp":"2026-08-24T00:00:00Z","type":"future_terminal","payload":{}}
        """.trimIndent()
        assertThrows(AidenRemoteContractException.InvalidJson::class.java) {
            AidenSSEParser.decodeStreamEvent(unknownWithoutTerminal.toByteArray())
        }
    }

    @Test
    fun agentAcceptanceDecodesSharedFixtureAndRejectsUnknownAcceptanceStatus() {
        val section = fixtureRoot().getValue("agentAcceptance").jsonObject
        assertEquals("agents:acceptance-v1", section.getValue("capability").jsonPrimitive.content)
        val roster = AidenChatProgressCodec.parseAgentRoster(section.getValue("agentRoster"))
        val agent = roster.agents.single()
        assertEquals(AidenChatAgentAcceptanceStatus.ACCEPTED, agent.acceptanceStatus)
        assertTrue(agent.milestones?.contains(AidenChatAgentMilestone.VERIFYING) == true)

        val badRoster = buildJsonObject {
            section.getValue("agentRoster").jsonObject.forEach { (key, value) ->
                if (key == "agents") {
                    put(key, buildJsonArray {
                        val first = value.jsonArray.first().jsonObject
                        add(buildJsonObject {
                            first.forEach { (k, v) -> put(k, v) }
                            put("acceptanceStatus", "bogus_status")
                        })
                    })
                } else {
                    put(key, value)
                }
            }
        }
        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseAgentRoster(badRoster)
        }
    }

    @Test
    fun agentCustomDecodesSharedFixtureAndRejectsUnsafeAgentName() {
        val section = fixtureRoot().getValue("agentCustom").jsonObject
        assertEquals("agents:custom-v1", section.getValue("capability").jsonPrimitive.content)
        val roster = AidenChatProgressCodec.parseAgentRoster(section.getValue("agentRoster"))
        val agent = roster.agents.single()
        assertEquals("security-auditor", agent.agentName)

        val badRoster = buildJsonObject {
            section.getValue("agentRoster").jsonObject.forEach { (key, value) ->
                if (key == "agents") {
                    put(key, buildJsonArray {
                        val first = value.jsonArray.first().jsonObject
                        add(buildJsonObject {
                            first.forEach { (k, v) -> put(k, v) }
                            put("agentName", "../Bad Name")
                        })
                    })
                } else {
                    put(key, value)
                }
            }
        }
        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseAgentRoster(badRoster)
        }
    }

    @Test
    fun agentUsageDecodesSharedFixtureAndRejectsInvalidUsage() {
        val section = fixtureRoot().getValue("agentUsage").jsonObject
        assertEquals("agents:usage-v1", section.getValue("capability").jsonPrimitive.content)
        assertTrue(AidenRemoteProtocol.FORBIDDEN_WIRE_KEYS.contains("modelResponseAliases"))
        assertTrue(AidenRemoteProtocol.FORBIDDEN_WIRE_KEYS.contains("modelScope"))
        val roster = AidenChatProgressCodec.parseAgentRoster(section.getValue("agentRoster"))
        val agent = roster.agents.single()
        assertEquals("Claude Sonnet 4.6", agent.modelLabel)
        assertEquals(AidenChatAgentEffort.HIGH, agent.effort)
        assertEquals(4200L, agent.usage?.inputTokens)
        assertEquals(1200L, agent.usage?.outputTokens)
        assertEquals(8400L, agent.usage?.cacheReadTokens)
        assertEquals(400L, agent.usage?.cacheWriteTokens)
        assertEquals(3L, agent.usage?.turns)
        assertEquals(0.0215, requireNotNull(agent.usage?.estimatedCostUsd), 1e-9)

        val badRoster = buildJsonObject {
            section.getValue("agentRoster").jsonObject.forEach { (key, value) ->
                if (key == "agents") {
                    put(key, buildJsonArray {
                        val first = value.jsonArray.first().jsonObject
                        add(buildJsonObject {
                            first.forEach { (k, v) ->
                                if (k == "usage") {
                                    put(k, buildJsonObject {
                                        v.jsonObject.forEach { (uk, uv) -> put(uk, uv) }
                                        put("estimatedCostUsd", -0.1)
                                    })
                                } else {
                                    put(k, v)
                                }
                            }
                        })
                    })
                } else {
                    put(key, value)
                }
            }
        }
        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseAgentRoster(badRoster)
        }
    }

    @Test
    fun agentWatchdogDecodesSharedFixtureAndRejectsInvalidStatus() {
        val section = fixtureRoot().getValue("agentWatchdog").jsonObject
        assertEquals("agents:watchdog-v1", section.getValue("capability").jsonPrimitive.content)
        for (key in listOf("watchdogGuidance", "watchdogFindings", "watchdogDigest", "watchdogPrompt", "watchdogReason")) {
            assertTrue(AidenRemoteProtocol.FORBIDDEN_WIRE_KEYS.contains(key))
        }
        val roster = AidenChatProgressCodec.parseAgentRoster(section.getValue("agentRoster"))
        val agent = roster.agents.single()
        assertEquals(AidenChatAgentWatchdogStatus.PASSED, agent.watchdogStatus)

        val badRoster = buildJsonObject {
            section.getValue("agentRoster").jsonObject.forEach { (key, value) ->
                if (key == "agents") {
                    put(key, buildJsonArray {
                        val first = value.jsonArray.first().jsonObject
                        add(buildJsonObject {
                            first.forEach { (k, v) -> put(k, v) }
                            put("watchdogStatus", "approved")
                        })
                    })
                } else {
                    put(key, value)
                }
            }
        }
        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseAgentRoster(badRoster)
        }
    }

    @Test
    fun agentWorkflowsDecodesSharedFixtureAndRejectsInvalidStatus() {
        val section = fixtureRoot().getValue("agentWorkflows").jsonObject
        assertEquals("agents:workflows-v1", section.getValue("capability").jsonPrimitive.content)
        for (key in listOf("skipReason", "stageHandoff", "handoffText", "workflowHandoff")) {
            assertTrue(AidenRemoteProtocol.FORBIDDEN_WIRE_KEYS.contains(key))
        }
        val roster = AidenChatProgressCodec.parseAgentRoster(section.getValue("agentRoster"))
        assertEquals(2, roster.agents.size)
        val first = roster.agents[0]
        assertEquals("lane-api", first.workflow?.laneId)
        assertEquals(AidenChatAgentWorkflowIsolation.LANE_WORKTREE, first.workflow?.isolation)
        assertEquals(
            listOf(
                AidenChatAgentMilestone.WORKFLOW_STARTED,
                AidenChatAgentMilestone.READING,
                AidenChatAgentMilestone.STAGE_COMPLETED
            ),
            first.milestones
        )
        val second = roster.agents[1]
        assertEquals(AidenChatAgentWorkflowLaneStatus.SKIPPED, second.workflow?.laneStatus)
        assertEquals("implement", second.workflow?.blockedByStageKey)
        assertEquals(listOf(AidenChatAgentMilestone.STAGE_SKIPPED), second.milestones)

        val badRoster = buildJsonObject {
            section.getValue("agentRoster").jsonObject.forEach { (key, value) ->
                if (key == "agents") {
                    put(key, buildJsonArray {
                        val agent0 = value.jsonArray.first().jsonObject
                        val wf0 = agent0.getValue("workflow").jsonObject
                        add(buildJsonObject {
                            agent0.forEach { (k, v) ->
                                if (k == "workflow") {
                                    put(k, buildJsonObject {
                                        wf0.forEach { (wk, wv) -> put(wk, wv) }
                                        put("laneStatus", "paused")
                                    })
                                } else {
                                    put(k, v)
                                }
                            }
                        })
                    })
                } else {
                    put(key, value)
                }
            }
        }
        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseAgentRoster(badRoster)
        }
    }

    @Test
    fun agentWorkflowResumeDecodesSharedFixtureAndRejectsInvalidFlag() {
        val section = fixtureRoot().getValue("agentWorkflowResume").jsonObject
        assertEquals("agents:workflow-resume-v1", section.getValue("capability").jsonPrimitive.content)
        for (key in listOf(
            "replaySummary", "replayStructuredOutputJson", "definitionDigest",
            "worktreeHeadSha", "activeClaim", "sanitizedPayloadJson", "reusableAuthority"
        )) {
            assertTrue(AidenRemoteProtocol.FORBIDDEN_WIRE_KEYS.contains(key))
        }
        val roster = AidenChatProgressCodec.parseAgentRoster(section.getValue("agentRoster"))
        assertEquals(1, roster.agents.size)
        val first = roster.agents[0]
        assertEquals(true, first.canResumeWorkflow)
        assertEquals(listOf(AidenChatAgentMilestone.STAGE_REUSED), first.milestones)
        assertEquals("wf_fixture_01", first.workflow?.workflowId)

        val badRoster = buildJsonObject {
            section.getValue("agentRoster").jsonObject.forEach { (key, value) ->
                if (key == "agents") {
                    put(key, buildJsonArray {
                        val agent0 = value.jsonArray.first().jsonObject
                        add(buildJsonObject {
                            agent0.forEach { (k, v) ->
                                if (k == "canResumeWorkflow") put(k, "yes") else put(k, v)
                            }
                        })
                    })
                } else {
                    put(key, value)
                }
            }
        }
        assertThrows(AidenRemoteContractException.UnsafePayloadField::class.java) {
            AidenChatProgressCodec.parseAgentRoster(badRoster)
        }
    }
}
