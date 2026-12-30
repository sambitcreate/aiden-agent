package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAttachmentController
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAttachmentControllerCache
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAttachmentInput
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAttachmentPolicy
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAttachmentSendBlock
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAttachmentTransport
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionController
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionKey
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionResumeTransport
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionStore
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionTransport
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotVoiceDraft
import sbtbiswas.AidenOnTheGo.features.bots.AidenRemoteBotSessionTransport
import sbtbiswas.AidenOnTheGo.features.bots.StagedBotAttachmentStatus
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentContent
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentKind
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentReference
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentUpload
import sbtbiswas.AidenOnTheGo.models.AidenBotConnectionRequestReceipt
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineProposalDecision
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineProposalRespondResult
import sbtbiswas.AidenOnTheGo.models.AidenBotSession
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionEvent
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionSendResponse
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionStateView
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionWire
import sbtbiswas.AidenOnTheGo.models.AidenBotWireJson
import sbtbiswas.AidenOnTheGo.models.AidenApprovalResponse
import sbtbiswas.AidenOnTheGo.models.AidenApprovalDecision
import sbtbiswas.AidenOnTheGo.models.AidenQuestionRespondRequest
import sbtbiswas.AidenOnTheGo.models.AidenBotQuestionAnswerReceipt
import sbtbiswas.AidenOnTheGo.models.AidenStreamInputMode
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileDocument
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import java.io.IOException
import java.nio.file.Files
import java.time.Instant
import java.util.Base64
import java.util.UUID
import java.util.concurrent.Executor

class AidenBotAttachmentsAndVoiceTest {
    private class FakeTransport : AidenBotAttachmentTransport {
        val uploads = mutableListOf<AidenAttachmentUpload>()
        val rawFlags = mutableListOf<Boolean>()
        val removed = mutableListOf<String>()
        var failuresRemaining = 0
        var uploadGate: CompletableDeferred<Unit>? = null
        var uploadStarted: CompletableDeferred<Unit>? = null
        var onProgressValues: List<Float> = listOf(0.25f, 0.5f, 0.25f)
        var downloaded: AidenAttachmentContent? = null
        var writtenFile: AidenWorkspaceFileDocument? = null
        private var uploadCounter = 0

        private fun nextReference(upload: AidenAttachmentUpload): AidenAttachmentReference {
            uploadCounter += 1
            val id = "att_" + uploadCounter.toString().padStart(12, '0') + "A".repeat(31)
            val size = when (upload) {
                is AidenAttachmentUpload.Image -> Base64.getDecoder().decode(upload.data).size
                is AidenAttachmentUpload.Text -> upload.text.toByteArray(Charsets.UTF_8).size
            }
            return AidenAttachmentReference(
                id = id,
                name = upload.name,
                mimeType = upload.mimeType,
                kind = upload.kind,
                size = size,
                expiresAt = Instant.now().plusSeconds(600)
            )
        }

        override suspend fun uploadAttachment(
            botId: String,
            upload: AidenAttachmentUpload,
            rawImages: Boolean,
            onProgress: ((Float) -> Unit)?
        ): AidenAttachmentReference {
            uploads += upload
            rawFlags += rawImages
            uploadStarted?.complete(Unit)
            for (value in onProgressValues) onProgress?.invoke(value)
            uploadGate?.await()
            if (failuresRemaining > 0) {
                failuresRemaining -= 1
                throw IOException("upload failed")
            }
            return nextReference(upload)
        }

        override suspend fun removeAttachment(botId: String, attachmentId: String) {
            removed += attachmentId
        }

        override suspend fun downloadAttachmentContent(botId: String, attachmentId: String): AidenAttachmentContent =
            downloaded ?: throw IOException("no content")

        override suspend fun writeConversationFile(
            chatId: String,
            fileId: String,
            content: String,
            expectedVersion: String
        ): AidenWorkspaceFileDocument =
            writtenFile ?: AidenWorkspaceFileDocument(
                id = fileId,
                displayPath = "notes.md",
                content = content,
                version = "v2",
                truncated = false
            )
    }

    private fun textInput(name: String, text: String, mimeType: String = "text/plain") =
        AidenBotAttachmentInput.text(name, text, mimeType)

    private fun imageController(
        transport: FakeTransport,
        normalized: ByteArray = byteArrayOf(1, 2, 3, 4),
        onPrepare: () -> Unit = {}
    ) = AidenBotAttachmentController(
        botId = "bot_fixture_attach",
        transport = transport,
        prepareImage = { _, name ->
            onPrepare()
            AidenAttachmentUpload.Image(
                name = name.substringBeforeLast('.').ifEmpty { "photo" } + ".png",
                mimeType = "image/png",
                data = Base64.getEncoder().encodeToString(normalized)
            )
        }
    )

    @Test
    fun stagedAttachmentsUploadInOrderAndClearWithoutDeletingTheReferences() = runBlocking {
        val transport = FakeTransport()
        val normalized = byteArrayOf(7, 6, 5, 4)
        val controller = imageController(transport, normalized)
        val failures = controller.attach(
            listOf(
                AidenBotAttachmentInput.image("photo.jpg", byteArrayOf(1, 2, 3), "image/jpeg"),
                textInput("notes.md", "# Groceries", "text/markdown")
            )
        )
        assertEquals(0, failures)
        assertEquals(2, transport.uploads.size)
        assertEquals(AidenAttachmentKind.IMAGE, transport.uploads[0].kind)
        assertEquals(AidenAttachmentKind.TEXT, transport.uploads[1].kind)
        assertEquals(listOf(false, false), transport.rawFlags)

        val items = controller.attachments.value
        assertEquals(listOf("photo.png", "notes.md"), items.map { it.filename })
        assertEquals(listOf(StagedBotAttachmentStatus.UPLOADED, StagedBotAttachmentStatus.UPLOADED), items.map { it.status })
        assertTrue(items.all { it.attachmentId?.startsWith("att_") == true })
        assertTrue(items.all { it.handle == it.attachmentId })
        assertTrue(items.all { it.reference?.isValid() == true })
        assertArrayEquals(normalized, controller.imageData(items[0].id))
        assertNull(controller.imageData(items[1].id))
        assertTrue(controller.holdsAttachments)
        assertEquals(2, controller.readyAttachmentIds().size)
        assertEquals(8, controller.remainingCapacity)
        assertEquals(2, controller.uploadedCount)

        val cleared = controller.clearOnSend()
        assertEquals(2, cleared.size)
        assertTrue(controller.attachments.value.isEmpty())
        assertFalse(controller.holdsAttachments)
        assertEquals(10, controller.remainingCapacity)
        assertTrue(transport.removed.isEmpty())
    }

    @Test
    fun countSourceSizeMimeAndScalarCapsRejectWithoutStaging() = runBlocking {
        val transport = FakeTransport()
        val controller = AidenBotAttachmentController("bot_fixture_attach", transport)

        val eleven = (1..11).map { textInput("note$it.txt", "file $it") }
        val staged = controller.stage(eleven)
        assertEquals(AidenBotAttachmentPolicy.MAX_ATTACHMENTS, staged.size)
        assertEquals(AidenBotAttachmentPolicy.MAX_ATTACHMENTS, controller.attachments.value.size)
        assertEquals(0, controller.remainingCapacity)
        assertEquals(1, controller.attach(listOf(textInput("extra.txt", "x"))))
        assertTrue(transport.uploads.isEmpty())
        controller.cancelPending()
        assertFalse(controller.holdsAttachments)

        val tooBigImage = ByteArray(AidenBotAttachmentPolicy.MAX_SOURCE_IMAGE_BYTES + 1)
        assertEquals(1, controller.attach(listOf(AidenBotAttachmentInput.image("huge.jpg", tooBigImage))))
        val tooBigText = ByteArray(AidenBotAttachmentPolicy.MAX_TEXT_BYTES + 1)
        assertEquals(1, controller.attach(listOf(AidenBotAttachmentInput.file("huge.txt", "text/plain", tooBigText))))
        assertEquals(1, controller.attach(listOf(AidenBotAttachmentInput.file("document.pdf", "application/pdf", byteArrayOf(1, 2)))))
        assertEquals(1, controller.attach(listOf(textInput("long.txt", "a".repeat(AidenBotAttachmentPolicy.MAX_TEXT_SCALARS + 1)))))
        assertTrue(controller.attachments.value.isEmpty())
        assertTrue(transport.uploads.isEmpty())

        assertEquals(1, controller.attach(listOf(AidenBotAttachmentInput.image("empty.png", ByteArray(0), "image/png"))))
        assertTrue(controller.attachments.value.isEmpty())
    }

    @Test
    fun uploadGoesFromStagedToUploadingWithMonotonicProgressThenUploaded() = runBlocking {
        val transport = FakeTransport()
        val gate = CompletableDeferred<Unit>()
        val started = CompletableDeferred<Unit>()
        transport.uploadGate = gate
        transport.uploadStarted = started
        val controller = imageController(transport)
        val staged = controller.stage(listOf(AidenBotAttachmentInput.image("photo.jpg", byteArrayOf(9, 8, 7)))).single()
        val id = staged.id
        assertEquals(StagedBotAttachmentStatus.STAGED, controller.attachments.value.single().status)

        val job = launch(Dispatchers.Default) { controller.upload(listOf(id)) }
        withTimeout(5_000) { started.await() }
        withTimeout(5_000) {
            while (controller.attachments.value.single().status != StagedBotAttachmentStatus.UPLOADING ||
                controller.attachments.value.single().progress < 0.5f
            ) {
                delay(5)
            }
        }
        val uploading = controller.attachments.value.single()
        assertEquals(StagedBotAttachmentStatus.UPLOADING, uploading.status)
        assertEquals(0.5f, uploading.progress, 0.001f)
        assertNull(uploading.attachmentId)

        gate.complete(Unit)
        withTimeout(5_000) { job.join() }
        val uploaded = controller.attachments.value.single()
        assertEquals(StagedBotAttachmentStatus.UPLOADED, uploaded.status)
        assertEquals(1f, uploaded.progress, 0.001f)
        assertNotNull(uploaded.attachmentId)
        assertEquals(1, transport.uploads.size)
    }

    @Test
    fun failedUploadKeepsItsPreparedUploadForRetry() = runBlocking {
        val transport = FakeTransport()
        transport.failuresRemaining = 1
        var prepareCalls = 0
        val controller = AidenBotAttachmentController(
            botId = "bot_fixture_attach",
            transport = transport,
            prepareText = { bytes, name, mimeType ->
                prepareCalls += 1
                AidenAttachmentUpload.Text(name, mimeType, String(bytes, Charsets.UTF_8))
            }
        )
        val failures = controller.attach(
            listOf(textInput("notes.md", "first", "text/markdown"), textInput("more.txt", "second"))
        )
        assertEquals(1, failures)
        val failed = controller.attachments.value[0]
        assertEquals(StagedBotAttachmentStatus.FAILED, failed.status)
        assertNotNull(failed.error)
        assertNull(failed.attachmentId)
        val succeeded = controller.attachments.value[1]
        assertEquals(StagedBotAttachmentStatus.UPLOADED, succeeded.status)
        assertEquals(1, controller.readyAttachmentIds().size)
        assertEquals(2, prepareCalls)

        assertTrue(controller.retry(failed.id))
        val retried = controller.attachments.value.first { it.id == failed.id }
        assertEquals(StagedBotAttachmentStatus.UPLOADED, retried.status)
        assertNull(retried.error)
        assertNotNull(retried.attachmentId)
        assertEquals(3, transport.uploads.size)
        assertEquals(2, prepareCalls)
        assertEquals(2, controller.readyAttachmentIds().size)
    }

    @Test
    fun removingUploadedAttachmentDeletesItRemotelyAndDropsLocalState() = runBlocking {
        val transport = FakeTransport()
        val controller = AidenBotAttachmentController(
            botId = "bot_fixture_attach",
            transport = transport,
            prepareText = { bytes, name, mimeType -> AidenAttachmentUpload.Text(name, mimeType, String(bytes, Charsets.UTF_8)) }
        )
        controller.attach(listOf(textInput("notes.txt", "hello")))
        val item = controller.attachments.value.single()
        controller.remove(item.id)
        assertTrue(controller.attachments.value.isEmpty())
        assertFalse(controller.holdsAttachments)
        assertEquals(listOf(item.attachmentId), transport.removed)
    }

    @Test
    fun removingAnUploadInFlightDeletesTheRacedReferenceWhenItReturns() = runBlocking {
        val transport = FakeTransport()
        val gate = CompletableDeferred<Unit>()
        val started = CompletableDeferred<Unit>()
        transport.uploadGate = gate
        transport.uploadStarted = started
        val controller = AidenBotAttachmentController(
            botId = "bot_fixture_attach",
            transport = transport,
            prepareText = { bytes, name, mimeType -> AidenAttachmentUpload.Text(name, mimeType, String(bytes, Charsets.UTF_8)) }
        )
        val staged = controller.stage(listOf(textInput("raced.txt", "ok"))).single()
        val job = launch(Dispatchers.Default) { controller.upload(listOf(staged.id)) }
        withTimeout(5_000) { started.await() }
        controller.remove(staged.id)
        assertTrue(controller.attachments.value.isEmpty())
        gate.complete(Unit)
        withTimeout(5_000) { job.join() }
        assertTrue(controller.attachments.value.isEmpty())
        assertEquals(1, transport.removed.size)
        assertTrue(AidenBotAttachmentPolicy.isValidAttachmentId(transport.removed.single()))
    }

    @Test
    fun discardAllDeletesUploadedReferencesAndDownloadAndWriteDelegate() = runBlocking {
        val transport = FakeTransport()
        val controller = AidenBotAttachmentController(
            botId = "bot_fixture_attach",
            transport = transport,
            prepareText = { bytes, name, mimeType -> AidenAttachmentUpload.Text(name, mimeType, String(bytes, Charsets.UTF_8)) }
        )
        controller.attach(listOf(textInput("notes.txt", "hello")))
        val uploaded = controller.attachments.value.single()
        controller.discardAll()
        assertTrue(controller.attachments.value.isEmpty())
        assertEquals(listOf(uploaded.attachmentId), transport.removed)

        val content = AidenAttachmentContent(byteArrayOf(1, 2, 3), "image/png")
        transport.downloaded = content
        val remoteId = "att_" + "B".repeat(43)
        assertArrayEquals(content.data, controller.downloadAttachmentContent(remoteId)?.data)
        assertArrayEquals(content.data, controller.imageData(remoteId))

        val written = controller.writeConversationFile("chat_1", "file_1", "new text", "v1")
        assertEquals("new text", written?.content)
        assertEquals("v2", written?.version)
    }


    private class RecordingSessionTransport(
        private val session: AidenBotSession
    ) : AidenBotSessionTransport, AidenBotSessionResumeTransport {
        val sentTexts = mutableListOf<String>()
        val sentAttachmentIds = mutableListOf<List<String>>()

        override suspend fun session(botId: String): AidenBotSession = session
        override fun events(botId: String): Flow<AidenBotSessionEvent> = events(botId, null)
        override fun events(botId: String, lastEventId: String?): Flow<AidenBotSessionEvent> = emptyFlow()
        override suspend fun send(
            botId: String,
            text: String,
            key: UUID,
            whenBusy: AidenStreamInputMode?
        ): AidenBotSessionSendResponse = send(botId, text, key, whenBusy, emptyList())

        override suspend fun send(
            botId: String,
            text: String,
            key: UUID,
            whenBusy: AidenStreamInputMode?,
            attachmentIds: List<String>
        ): AidenBotSessionSendResponse {
            sentTexts += text
            sentAttachmentIds += attachmentIds
            return AidenBotSessionSendResponse("1", false, AidenBotSessionState.IDLE, false)
        }

        override suspend fun resume(botId: String, key: UUID): AidenBotSessionStateView =
            throw UnsupportedOperationException()

        override suspend fun dismiss(botId: String, key: UUID): AidenBotSessionStateView =
            throw UnsupportedOperationException()

        override suspend fun stop(botId: String, key: UUID): AidenBotSessionStateView =
            throw UnsupportedOperationException()

        override suspend fun answerQuestion(
            botId: String,
            waitId: String,
            request: AidenQuestionRespondRequest,
            key: UUID
        ): AidenBotQuestionAnswerReceipt = throw UnsupportedOperationException()

        override suspend fun requestConnection(botId: String, pluginId: String, key: UUID): AidenBotConnectionRequestReceipt =
            throw UnsupportedOperationException()

        override suspend fun respondToApproval(
            waitId: String,
            decision: AidenApprovalDecision,
            key: UUID
        ): AidenApprovalResponse = throw UnsupportedOperationException()

        override suspend fun respondToRoutineProposal(
            botId: String,
            proposalId: String,
            decision: AidenBotRoutineProposalDecision,
            key: UUID
        ): AidenBotRoutineProposalRespondResult = throw UnsupportedOperationException()
    }

    @Test
    fun remoteBotSessionTransportSendsNativeAttachmentIdsAndKeepsResumeInterface() = runBlocking {
        val server = MockWebServer()
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "application/json")
                .setBody("""{"submissionId":"18","deduped":false,"state":"idle","interrupted":false}""")
        )
        server.start()
        try {
            val client = AidenRemoteClient(
                endpoint = server.url("/").toString().trimEnd('/'),
                credential = "test-token",
                customOkHttpClient = OkHttpClient()
            )
            val transport: AidenBotSessionTransport = AidenRemoteBotSessionTransport(client)
            assertTrue(transport is AidenBotSessionResumeTransport)
            val key = UUID.randomUUID()
            val attachmentId = "att_" + "C".repeat(43)
            val receipt = transport.send("bot_fixture", "", key, null, listOf(attachmentId))
            assertEquals("18", receipt.submissionId)

            val request = server.takeRequest()
            assertEquals("POST", request.method)
            assertEquals("/bots/bot_fixture/messages", request.path)
            assertEquals("Bearer test-token", request.getHeader("Authorization"))
            assertEquals(key.toString().lowercase(), request.getHeader("Idempotency-Key"))
            val body = AidenBotWireJson.json.parseToJsonElement(request.body.readUtf8()).jsonObject
            assertEquals("", body.getValue("text").jsonPrimitive.content)
            assertEquals(listOf(attachmentId), body.getValue("attachmentIds").jsonArray.map { it.jsonPrimitive.content })
            assertFalse(body.containsKey("whenBusy"))
            assertEquals(setOf("text", "attachmentIds"), body.keys)
        } finally {
            server.shutdown()
        }
    }

    @Test
    fun attachmentsOnlySendUsesNativeAttachmentIdsAndSurvivesOutboxDiskRoundTrip() = runBlocking {
        val root = Files.createTempDirectory("aiden-bot-attachments-outbox").toFile()
        try {
            val attachmentIds = listOf("att_" + "D".repeat(43))
            val key = AidenBotSessionKey("instance_fixture", "device_fixture", "bot_fixture_attach")
            val store = AidenBotSessionStore(root, io = Executor { it.run() }, nowMs = { 1_000L })
            val session = AidenBotSession(
                botId = "bot_fixture_attach",
                epoch = "epoch_fixture",
                seq = 1,
                state = AidenBotSessionState.IDLE,
                interrupted = false,
                entries = emptyList(),
                hasOlder = false,
                question = null,
                approval = null
            )
            val transport = RecordingSessionTransport(session)
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val controller = AidenBotSessionController(
                botId = session.botId,
                transport = transport,
                scope = scope,
                sessionKey = key,
                store = store,
                nowMs = { 1_000L }
            )
            controller.refetch()
            assertFalse("blank text without attachments is still refused", controller.send("   "))
            assertTrue(controller.send("", null, attachmentIds))

            assertEquals(listOf(""), transport.sentTexts)
            assertEquals(listOf(attachmentIds), transport.sentAttachmentIds)
            val sent = controller.state.value.outgoing.single()
            assertEquals(attachmentIds, sent.attachmentIds)
            assertEquals("", sent.text)

            val recordFile = root.walkTopDown().first { it.isFile }
            val stored = recordFile.readText()
            assertTrue(stored.contains(attachmentIds.single()))
            assertFalse(stored.contains("\u200B"))
            controller.stopFollowing()

            val reopened = AidenBotSessionStore(root, io = Executor { it.run() }, nowMs = { 1_000L })
            val owner = Any()
            assertNull(reopened.adoptOutbox(key, owner))
            val restored = reopened.restoreOutbox(key, owner)
            assertEquals(attachmentIds, restored.messages.single().attachmentIds)
            assertEquals("", restored.messages.single().text)
        } finally {
            root.deleteRecursively()
        }
    }

    @Test
    fun policyMatchesBotAttachmentsBoundsAndTextTypes() {
        assertTrue(AidenBotAttachmentPolicy.hostAdvertises(listOf("bot-attachments-v1")))
        assertFalse(AidenBotAttachmentPolicy.hostAdvertises(listOf("bot-activity-v1")))
        assertFalse(AidenBotAttachmentPolicy.hostAdvertises(null))
        assertEquals(10, AidenBotAttachmentPolicy.MAX_ATTACHMENTS)
        assertEquals(8 * 1_048_576, AidenBotAttachmentPolicy.MAX_IMAGE_BYTES)
        assertEquals(32 * 1_048_576, AidenBotAttachmentPolicy.MAX_SOURCE_IMAGE_BYTES)
        assertEquals(400_000, AidenBotAttachmentPolicy.MAX_TEXT_BYTES)
        assertEquals("text/markdown", AidenBotAttachmentPolicy.canonicalTextMimeType("", "notes.md"))
        assertEquals("text/plain", AidenBotAttachmentPolicy.canonicalTextMimeType("", "notes.txt"))
        assertNull(AidenBotAttachmentPolicy.canonicalTextMimeType("application/pdf", "report.pdf"))
        assertFalse(AidenBotAttachmentPolicy.safeFilename("dir/notes.txt").contains('/'))
        assertFalse(AidenBotAttachmentPolicy.safeFilename("dir\\notes.txt").contains('\\'))
        assertTrue(AidenBotAttachmentPolicy.isValidAttachmentId("att_" + "A".repeat(43)))
        assertFalse(AidenBotAttachmentPolicy.isValidAttachmentId("att_short"))
    }

    @Test
    fun voiceTranscriptsAppendToTheDraftAndStayWithinTheMessageLimit() {
        assertEquals("Please send it", AidenBotVoiceDraft.append("Please ", "send it"))
        assertEquals("Send it", AidenBotVoiceDraft.append("", "  Send it  "))
        assertEquals("Keep this", AidenBotVoiceDraft.append("Keep this", "   "))
        assertEquals("Hello world", AidenBotVoiceDraft.append("Hello", "world"))
        val limit = AidenBotSessionWire.MAX_MESSAGE_LENGTH
        val bounded = AidenBotVoiceDraft.bounded("a".repeat(limit + 10))
        assertEquals(limit, bounded.length)
        val appended = AidenBotVoiceDraft.append("a".repeat(limit - 5), "1234567890")
        assertEquals(limit, appended.length)
        assertTrue(appended.startsWith("a".repeat(limit - 5)))
    }

    @Test
    fun checkReadyToSendBlocksOnFailedOrExpiredAttachmentsAndTransitionsExpiredToRetryableFailed() = runBlocking {
        var currentNow = Instant.parse("2026-08-01T12:00:00Z")
        val transport = object : AidenBotAttachmentTransport {
            var shouldFail = false
            var counter = 0
            override suspend fun uploadAttachment(
                botId: String,
                upload: AidenAttachmentUpload,
                rawImages: Boolean,
                onProgress: ((Float) -> Unit)?
            ): AidenAttachmentReference {
                if (shouldFail) throw IOException("temporary failure")
                counter++
                val id = "att_" + counter.toString().padStart(12, '0') + "E".repeat(31)
                return AidenAttachmentReference(
                    id = id,
                    name = upload.name,
                    mimeType = upload.mimeType,
                    kind = upload.kind,
                    size = 4,
                    expiresAt = currentNow.plusSeconds(60)
                )
            }
        }
        val controller = AidenBotAttachmentController(
            botId = "bot_fixture_guard",
            transport = transport,
            now = { currentNow },
            prepareText = { bytes, name, mimeType -> AidenAttachmentUpload.Text(name, mimeType, String(bytes, Charsets.UTF_8)) }
        )

        // Empty list is ready to send.
        assertNull(controller.checkReadyToSend())

        // One uploaded + one failed blocks send as FAILED and keeps both items.
        assertEquals(0, controller.attach(listOf(textInput("ok.txt", "good"))))
        transport.shouldFail = true
        assertEquals(1, controller.attach(listOf(textInput("bad.txt", "fail"))))
        assertEquals(AidenBotAttachmentSendBlock.FAILED, controller.checkReadyToSend())
        assertEquals(2, controller.attachments.value.size)

        // Retrying the failed attachment unblocks sending.
        transport.shouldFail = false
        val failedItem = controller.attachments.value.first { it.isFailed }
        assertTrue(controller.retry(failedItem.id))
        assertNull(controller.checkReadyToSend())

        // Advancing time past expiresAt blocks send as EXPIRED and marks items FAILED so Retry works.
        currentNow = currentNow.plusSeconds(120)
        assertEquals(AidenBotAttachmentSendBlock.EXPIRED, controller.checkReadyToSend())
        assertTrue(controller.attachments.value.all { it.isFailed && it.attachmentId == null && it.upload != null })
        assertEquals(AidenBotAttachmentSendBlock.FAILED, controller.checkReadyToSend())

        // Retrying expired attachments uploads fresh valid references.
        for (item in controller.attachments.value) {
            assertTrue(controller.retry(item.id))
        }
        assertNull(controller.checkReadyToSend())
        assertEquals(2, controller.readyAttachmentIds().size)
    }

    @Test
    fun clearSentAndClearOnSendPreserveFailedAndUnsentAttachments() = runBlocking {
        val transport = FakeTransport()
        transport.failuresRemaining = 1
        val controller = AidenBotAttachmentController(
            botId = "bot_fixture_partial_clear",
            transport = transport,
            prepareText = { bytes, name, mimeType -> AidenAttachmentUpload.Text(name, mimeType, String(bytes, Charsets.UTF_8)) }
        )

        // First fails, second and third succeed.
        assertEquals(
            1,
            controller.attach(
                listOf(
                    textInput("failed.txt", "one"),
                    textInput("sent.txt", "two"),
                    textInput("unsent.txt", "three")
                )
            )
        )
        val failed = controller.attachments.value[0]
        val sent = controller.attachments.value[1]
        val unsent = controller.attachments.value[2]
        assertTrue(failed.isFailed)
        assertTrue(sent.isUploaded)
        assertTrue(unsent.isUploaded)

        // clearSent removes ONLY the attachment ID that was actually sent.
        val cleared = controller.clearSent(setOf(sent.attachmentId!!))
        assertEquals(listOf(sent.id), cleared.map { it.id })
        assertEquals(listOf(failed.id, unsent.id), controller.attachments.value.map { it.id })
        assertTrue(transport.removed.isEmpty())

        // clearOnSend with no arguments clears uploaded items while leaving failed items intact.
        val clearedRemainingUploaded = controller.clearOnSend()
        assertEquals(listOf(unsent.id), clearedRemainingUploaded.map { it.id })
        assertEquals(listOf(failed.id), controller.attachments.value.map { it.id })
        assertTrue(controller.attachments.value.single().isFailed)
    }

    @Test
    fun controllerCacheRetainsStagedUploadsAcrossConfigChangeAndReleasesOnTrueExit() = runBlocking {
        val cache = AidenBotAttachmentControllerCache()
        val transport = FakeTransport()
        val key = "inst_1|dev_1|1000|42|bot_rotate"

        val first = cache.acquire(key) {
            AidenBotAttachmentController(
                botId = "bot_rotate",
                transport = transport,
                prepareText = { bytes, name, mimeType -> AidenAttachmentUpload.Text(name, mimeType, String(bytes, Charsets.UTF_8)) }
            )
        }
        assertEquals(0, first.attach(listOf(textInput("kept.txt", "survives rotation"))))
        assertEquals(1, first.uploadedCount)

        // Simulating Activity recreation: acquire returns the exact controller with its staged upload.
        val afterRotation = cache.acquire(key) {
            error("Should reuse cached controller across configuration change")
        }
        assertTrue(first === afterRotation)
        assertEquals(1, afterRotation.uploadedCount)
        assertEquals("kept.txt", afterRotation.attachments.value.single().filename)

        // Releasing a different instance does not evict the active controller.
        val unrelated = AidenBotAttachmentController("bot_rotate", transport)
        assertFalse(cache.release(key, unrelated))
        assertTrue(cache.peek(key) === first)

        // True exit releases cleanly.
        assertTrue(cache.release(key, afterRotation))
        assertNull(cache.peek(key))
    }
}
