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
    var sendDelay: CompletableDeferred<Unit>? = null
    var taskCallsBeforeStop = 0
    var sessionState = "idle"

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
            "sessions.list" -> Json.parseToJsonElement(
                """{"sessions":[{"id":"s-1","title":"Notes","state":"$sessionState"}]}""",
            ).jsonObject
            "chat.send" -> {
                sendDelay?.await()
                buildJsonObject { put("accepted", true) }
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
    fun web_sync_replays_only_the_uncommitted_attempt() = runBlocking {
        val backend = FakeChatBackend()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val vm = ChatViewModel(backend, UnusedAttachments(), customScope = scope)
            vm.open("s-1")
            fun replayed() = vm.buildWebSyncMessages(vm.state.value).mapNotNull { it.obj("event") }
            suspend fun push(type: String, json: String) {
                backend.events.emit(LinkEvent("s-1", 4L, type, Json.parseToJsonElement(json).jsonObject))
            }
            push("delta", """{"kind":"thinking","text":"reason"}""")
            push("delta", """{"kind":"text","text":"prefix"}""")
            assertEquals(listOf("reason", "prefix"), replayed().map { it.text("text") })

            push("retry", """{"attempt":2,"delay_ms":5000,"cause":"timeout"}""")
            assertEquals("retry", replayed().single().text("kind"))
            assertTrue(checkNotNull(replayed().single().long("delay_ms")) in 0..5000)
            push("delta", """{"kind":"text","text":"new attempt"}""")
            assertEquals("new attempt", replayed().single().text("text"))
            push("record", """{"seq":4,"body":{"kind":"assistant","text":"new attempt","complete":true}}""")
            assertTrue(replayed().isEmpty())

            backend.events.emit(LinkEvent("s-1", 5L, "delta", buildJsonObject { put("kind", "text"); put("text", "another") }))
            vm.open("s-2")
            assertTrue(replayed().isEmpty())
        } finally {
            scope.cancel()
        }
    }

    @Test
    fun waiting_for_an_answer_prevents_entering_or_submitting_edit() = runBlocking {
        val backend = FakeChatBackend()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val vm = ChatViewModel(backend, UnusedAttachments(), customScope = scope)
            vm.open("s-1")
            val view = vm.state.value.view
            vm.startEdit(view, 1L, "old draft")
            assertEquals("old draft", vm.state.value.editing?.text)
            val question = """{"seq":4,"body":{"kind":"tool_call","tool":"ask_user","call_id":"q","arguments":{}}}"""
            backend.events.emit(LinkEvent("s-1", 4L, "record", Json.parseToJsonElement(question).jsonObject))
            vm.startEdit(view, 2L, "new draft")
            assertEquals("old draft", vm.state.value.editing?.text)
            var accepted: Boolean? = null
            vm.edit(1L, "edited") { accepted = it }
            assertEquals(false, accepted)
            assertTrue(backend.calls.none { it.first == "chat.edit" })
        } finally {
            scope.cancel()
        }
    }

    @Test
    fun late_send_does_not_scroll_the_next_conversation() = runBlocking {
        val backend = FakeChatBackend()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val vm = ChatViewModel(backend, UnusedAttachments(), customScope = scope)
            vm.open("s-1")
            val sent = CompletableDeferred<Unit>()
            val gate = CompletableDeferred<Unit>()
            backend.sendDelay = gate
            val scrolls = mutableListOf<Long?>()
            val collector = launch(Dispatchers.Unconfined) {
                vm.webEvents.collect { event ->
                    if (event.text("type") == "scroll_to_bottom") scrolls += event.long("generation")
                }
            }
            vm.send("first message", emptyList()) { sent.complete(Unit) }
            vm.open("s-2")
            gate.complete(Unit)
            withTimeout(1_000) { sent.await() }
            assertTrue(scrolls.isEmpty())

            vm.send("another message", emptyList()) {}
            assertEquals(listOf(vm.state.value.view.toLong()), scrolls)
            collector.cancel()
        } finally {
            scope.cancel()
        }
    }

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
            vm.requestRegenerate(staleGen, 2L) { "missing model" }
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
    @Test
    fun compaction_says_when_it_starts_and_when_it_ends() = runBlocking {
        val backend = FakeChatBackend()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val vm = ChatViewModel(backend, UnusedAttachments(), customScope = scope)
            val said = mutableListOf<String>()
            scope.launch { vm.messages.collect { said += it } }
            suspend fun sessionsChanged() = backend.events.emit(LinkEvent(null, 0L, "sessions_changed", buildJsonObject {}))

            backend.sessionState = "running"
            vm.compact("s-1", "started", "%1${"$"}s done")
            sessionsChanged()
            assertEquals(listOf("started"), said)
            backend.sessionState = "idle"
            sessionsChanged()
            assertEquals(listOf("started", "Notes done"), said)

            // A failed compaction is reported by the daemon's error, never as done.
            backend.sessionState = "running"
            vm.compact("s-1", "started", "%1${"$"}s done")
            backend.events.emit(
                LinkEvent(null, 0L, "error", buildJsonObject { put("session_id", "s-1"); put("operation", "compact"); put("reason", "no model") }),
            )
            backend.sessionState = "idle"
            sessionsChanged()
            assertEquals(listOf("started", "Notes done", "started", "no model"), said)

            // A queued message that could not be sent afterwards does not cancel the done notice.
            said.clear()
            backend.sessionState = "running"
            vm.compact("s-1", "started", "%1${"$"}s done")
            backend.events.emit(LinkEvent(null, 0L, "error", buildJsonObject { put("session_id", "s-1"); put("reason", "busy") }))
            backend.sessionState = "idle"
            sessionsChanged()
            assertEquals(listOf("started", "busy", "Notes done"), said)
        } finally {
            scope.cancel()
        }
    }
}
