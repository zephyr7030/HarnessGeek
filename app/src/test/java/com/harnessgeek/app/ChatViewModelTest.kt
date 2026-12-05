package com.harnessgeek.app

import android.net.Uri
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private class FakeChatBackend : ChatBackend {
    override val generation = MutableStateFlow(0L)
    override val events = MutableSharedFlow<LinkEvent>(extraBufferCapacity = 64)

    val calls = mutableListOf<Pair<String, JsonObject>>()
    val taskRequests = mutableListOf<String>()

    var snapshotDelay: CompletableDeferred<Unit>? = null
    var rawRecordDelay: CompletableDeferred<Unit>? = null
    var taskCallsBeforeStop = 0

    override suspend fun call(operation: String, payload: JsonObject): JsonObject {
        calls += operation to payload
        return when (operation) {
            "session.snapshot" -> {
                snapshotDelay?.await()
                buildJsonObject {
                    put("seq", 3)
                    put("more", true)
                    put(
                        "records",
                        JsonArray(
                            listOf(
                                Json.parseToJsonElement(
                                    """{"seq":1,"at_ms":1,"body":{"kind":"user","text":"hi","source":"user"}}""",
                                ),
                                Json.parseToJsonElement(
                                    """{"seq":2,"at_ms":2,"body":{"kind":"assistant","text":"hello","complete":true}}""",
                                ),
                                Json.parseToJsonElement(
                                    """{"seq":3,"at_ms":3,"body":{"kind":"summary","text":"sum"}}""",
                                ),
                            ),
                        ),
                    )
                }
            }
            "session.record" -> {
                rawRecordDelay?.await()
                Json.parseToJsonElement(
                    """{"seq":2,"at_ms":2,"body":{"kind":"assistant","text":"full-reply","complete":true}}""",
                ).jsonObject
            }
            else -> buildJsonObject {}
        }
    }

    override suspend fun submit(envelope: ByteArray): ByteArray {
        val obj = Json.parseToJsonElement(envelope.decodeToString()).jsonObject
        val payload = obj["payload"]?.jsonObject
        val taskId = payload?.get("input")?.jsonObject?.get("task_id")?.jsonPrimitive?.content.orEmpty()
        taskRequests += taskId
        taskCallsBeforeStop += 1
        return """{"result":{"task_id":"$taskId","state":"running","stdout":"tick-$taskCallsBeforeStop"}}""".encodeToByteArray()
    }
}

private class UnusedAttachments : AttachmentSource {
    override fun describe(uri: Uri, image: Boolean) = PendingAttachment(uri, "x", image)
    override suspend fun read(attachment: PendingAttachment) = PreparedAttachment(attachment.name, ByteArray(0), attachment.image)
}

class ChatViewModelTest {
    @Test
    fun stale_generation_page_actions_are_discarded() = runBlocking {
        val backend = FakeChatBackend()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val vm = ChatViewModel(backend, UnusedAttachments(), taskPollMillis = 15L, customScope = scope)
            vm.open("s-1")
            val currentGen = vm.state.value.view
            val staleGen = currentGen - 1

            backend.calls.clear()
            vm.loadOlder(staleGen, 1L)
            vm.expandTool(staleGen, 2L)
            vm.watchTask(staleGen, "t-1")
            vm.cancelTask(staleGen, "t-1")
            vm.startEdit(staleGen, 1L, "edited")
            vm.requestRegenerate(staleGen, 2L, "missing model")
            vm.exportReply(staleGen, 2L)
            vm.answerOption(staleGen, "c-1", "Yes")
            vm.requestAnswerOther(staleGen, "c-1")
            vm.retry(staleGen)
            vm.openDiff(staleGen, 2L)
            vm.openSummary(staleGen, 3L)

            assertTrue(backend.calls.isEmpty())
            assertTrue(backend.taskRequests.isEmpty())
            assertNull(vm.state.value.editing)
            assertNull(vm.state.value.regeneratingSeq)
            assertNull(vm.state.value.summaryDialogText)

            // In-flight record/tool expansion is also discarded if view switches before it finishes.
            val gate = CompletableDeferred<Unit>()
            backend.rawRecordDelay = gate
            val captured = mutableListOf<JsonObject>()
            val collector = launch(Dispatchers.Unconfined) { vm.webEvents.collect { captured += it } }
            vm.expandTool(currentGen, 2L)
            vm.open("s-2")
            gate.complete(Unit)
            assertTrue(captured.none { it["type"]?.jsonPrimitive?.content == "tool_result" })
            collector.cancel()
        } finally {
            scope.cancel()
        }
    }

    @Test
    fun task_subscription_stops_when_switching_conversations() = runBlocking {
        val backend = FakeChatBackend()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val vm = ChatViewModel(backend, UnusedAttachments(), taskPollMillis = 20L, customScope = scope)
            vm.open("s-1")
            val gen1 = vm.state.value.view

            val taskEvents = mutableListOf<JsonObject>()
            val collector = launch(Dispatchers.Unconfined) {
                vm.webEvents.collect { event ->
                    if (event["type"]?.jsonPrimitive?.content == "task_output") {
                        taskEvents += event
                    }
                }
            }

            vm.watchTask(gen1, "task-99")
            withTimeout(1_000) {
                while (taskEvents.isEmpty()) {
                    kotlinx.coroutines.delay(5)
                }
            }
            assertEquals(gen1, taskEvents.first()["generation"]?.jsonPrimitive?.int)

            vm.open("s-2")
            val requestsAtSwitch = backend.taskRequests.size
            val eventsAtSwitch = taskEvents.size
            kotlinx.coroutines.delay(100)
            assertEquals(requestsAtSwitch, backend.taskRequests.size)
            assertEquals(eventsAtSwitch, taskEvents.size)
            collector.cancel()
        } finally {
            scope.cancel()
        }
    }
}
