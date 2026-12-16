package com.harnessgeek.app

import android.net.LocalServerSocket
import android.net.LocalSocket
import android.net.LocalSocketAddress
import android.os.SystemClock
import android.util.Log
import androidx.annotation.MainThread
import com.harnessgeek.ui.client.ClientState
import com.harnessgeek.ui.client.RuntimeConnection
import android.content.res.Resources
import com.harnessgeek.ui.client.resolveContextRefresh
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put

/** One pushed event: `sessionId` null is the global stream (architecture.md §6). */
data class LinkEvent(val sessionId: String?, val seq: Long, val event: String, val payload: JsonObject)

/** A request the daemon refused, with its error code and reason. */
private const val REQUEST_TIMEOUT_MILLIS = 30_000L
private const val SLOW_REQUEST_TIMEOUT_MILLIS = 120_000L
private val SLOW_OPERATIONS = setOf("sessions.compact", "providers.models", "reset_runtime_data")

class LinkRefusal(val code: String, val reason: String, val detail: String? = null) : IOException("$code: $reason")

/** The one place a failure becomes text for the user: the daemon's reason and peer detail, else the exception message. */
internal fun failureText(failure: Throwable): String =
    if (failure is LinkRefusal) listOfNotNull(failure.reason.ifEmpty { failure.code }, failure.detail).joinToString("\n")
    else failure.message ?: failure.toString()

/** What the daemon reports about itself on the `status` operation. */
data class DaemonStatus(
    val versionName: String,
    val versionCode: Long,
    val started: Boolean,
    /** The error code that keeps the Runtime from starting, while it is not started. */
    val startFailure: String?,
    /** False when the module was disabled or removed after the Runtime started: root work stops. */
    val moduleReady: Boolean = true,
)

/**
 * The frontend link: this App listens on its abstract socket and the root daemon connects to it.
 * The App accepts only a root peer; the daemon in turn answers only this package's uid. Every
 * request is answered by the daemon, which is the only owner of the state the App shows.
 */
class DaemonConnection(
    private val packageName: String,
    private val socketName: String,
    private val reverseRequest: suspend (String, JsonObject, Boolean) -> JsonElement,
    /** Client-side failures are shown to the user, so their reasons come from resources. */
    private val resources: Resources,
) : RuntimeConnection, ChatBackend {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mutableState = MutableStateFlow<ClientState>(ClientState.Connecting)
    private val mutableDaemon = MutableStateFlow<DaemonStatus?>(null)
    private val requestIds = AtomicLong(0)
    private val pending = ConcurrentHashMap<Long, CompletableDeferred<JsonObject>>()

    private val linkStateLock = Any()
    private val links = MutableStateFlow<Link?>(null)
    private val activityVisible = MutableStateFlow(false)
    private val wakeSignal = MutableStateFlow(0L)
    private var startedActivities = 0

    private val mutableEvents = MutableSharedFlow<LinkEvent>(
        extraBufferCapacity = EVENT_BUFFER,
        onBufferOverflow = BufferOverflow.SUSPEND,
    )
    private val mutableGeneration = MutableStateFlow(0L)

    override val state: StateFlow<ClientState> = mutableState.asStateFlow()

    /** Events in arrival order; a collector that falls behind holds the link's reader. */
    override val events: SharedFlow<LinkEvent> = mutableEvents.asSharedFlow()

    /** Counts established links: a new value means every snapshot must be read again. */
    override val generation: StateFlow<Long> = mutableGeneration.asStateFlow()

    /** The daemon's own facts, or null while no daemon is connected. */
    val daemon: StateFlow<DaemonStatus?> = mutableDaemon.asStateFlow()

    /** Whether any activity of this App is currently started (visible in the foreground). */
    val visible: StateFlow<Boolean> = activityVisible.asStateFlow()

    /** Whether a root daemon link is currently established. */
    private val mutableConnected = MutableStateFlow(false)
    val connected: StateFlow<Boolean> = mutableConnected.asStateFlow()

    private class Link(val socket: LocalSocket, val output: DataOutputStream) {
        val reverseRequests = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    }

    /** Opens the socket the daemon connects to; the link lives as long as this process. */
    fun start() {
        val server = LocalServerSocket(socketName)
        Thread({ acceptLoop(server) }, "harnessgeek-daemon-link").start()
        scope.launch {
            combine(links, activityVisible, wakeSignal) { connection, visible, _ -> connection to visible }
                .collectLatest { (connection, visible) ->
                    if (connection != null) reportVisibility(connection, visible)
                    else if (visible) awaitDaemon()
                }
        }
        scope.launch {
            while (true) {
                delay(REFRESH_MILLIS)
                if (activityVisible.value && links.value != null && mutableState.subscriptionCount.value > 0) refresh()
            }
        }
    }

    @MainThread
    fun activityVisibilityChanged(started: Boolean) {
        startedActivities += if (started) 1 else -1
        activityVisible.value = startedActivities > 0
    }

    /** Wakes the daemon immediately after a cold reverse-request service start binds the socket. */
    fun pokeDaemon() {
        if (links.value != null) return
        scope.launch {
            runCatching {
                LocalSocket().use { socket ->
                    socket.connect(LocalSocketAddress("$socketName.wake", LocalSocketAddress.Namespace.ABSTRACT))
                }
            }
        }
    }

    private fun notConnected() = LinkRefusal("NOT_CONNECTED", resources.getString(R.string.link_not_connected))

    override fun recheck() {
        if (!activityVisible.value) return
        if (links.value != null) {
            scope.launch { refresh() }
        } else {
            mutableState.value = ClientState.Connecting
            wakeSignal.value = wakeSignal.value + 1L
        }
    }

    override suspend fun submit(envelope: ByteArray): ByteArray =
        submitOn(links.value ?: throw notConnected(), envelope)

    private suspend fun submitOn(connection: Link, envelope: ByteArray): ByteArray {
        val payload = buildJsonObject { put("envelope", Json.parseToJsonElement(envelope.decodeToString())) }
        val reply = request("submit", payload, connection)
        // A daemon that cannot run the request answers with its own error instead of an envelope.
        if (reply["outcome"] == null && reply["error"] != null) throw LinkRefusal("RUNTIME_NOT_STARTED", resources.getString(R.string.link_runtime_not_started))
        return reply.toString().encodeToByteArray()
    }

    override suspend fun maintenanceState(): String = request("maintenance_state").toString()

    override suspend fun diagnosticsSnapshot(): String = request("diagnostics_snapshot").toString()

    override suspend fun resetRuntimeData(): String = maintenanceReply(request("reset_runtime_data"))

    /** A refused maintenance request carries `{code}` at the top, as the product parsers read it. */
    private fun maintenanceReply(reply: JsonObject): String {
        val error = reply["error"] as? JsonObject ?: return reply.toString()
        return buildJsonObject {
            put("code", (error["code"] as? JsonPrimitive)?.contentOrNull ?: "INTERNAL_ERROR")
        }.toString()
    }

    /** An agent operation; a refusal throws [LinkRefusal], a lost link [IOException]. */
    override suspend fun call(operation: String, payload: JsonObject): JsonObject {
        val reply = request(operation, payload)
        val error = reply["error"] as? JsonObject ?: return reply
        throw LinkRefusal(error.text("code") ?: "INTERNAL_ERROR", error.text("reason").orEmpty(), error.text("peer_reason"))
    }

    private suspend fun awaitDaemon() {
        val started = SystemClock.elapsedRealtime()
        synchronized(linkStateLock) {
            if (links.value == null) mutableState.value = ClientState.Connecting
        }
        while (links.value == null) {
            val reachable = try {
                LocalSocket().use { socket ->
                    socket.connect(LocalSocketAddress("$socketName.wake", LocalSocketAddress.Namespace.ABSTRACT))
                    socket.peerCredentials.uid == 0
                }
            } catch (_: IOException) {
                false
            }
            synchronized(linkStateLock) {
                if (links.value == null) {
                    mutableState.value = if (reachable || SystemClock.elapsedRealtime() - started < ABSENT_AFTER_MILLIS) {
                        ClientState.Connecting
                    } else {
                        ClientState.Unavailable(BACKEND_NOT_CONNECTED)
                    }
                }
            }
            delay(WAKE_RETRY_MILLIS)
        }
    }

    private suspend fun reportVisibility(connection: Link, visible: Boolean) {
        try {
            val reply = request(VISIBILITY_OPERATION, buildJsonObject { put("visible", visible) }, connection)
            val error = reply["error"] as? JsonObject
            if (error != null) Log.w(TAG, "Daemon refused frontend visibility: ${error.text("reason")}")
        } catch (failure: IOException) {
            Log.w(TAG, "Cannot report frontend visibility", failure)
            runCatching { connection.socket.close() }
        }
    }

    private suspend fun request(
        operation: String,
        payload: JsonObject = JsonObject(emptyMap()),
        current: Link = links.value ?: throw notConnected(),
    ): JsonObject {
        val id = requestIds.incrementAndGet()
        val answer = CompletableDeferred<JsonObject>()
        pending[id] = answer
        val slow = operation in SLOW_OPERATIONS
        val timeoutMs = if (slow) SLOW_REQUEST_TIMEOUT_MILLIS else REQUEST_TIMEOUT_MILLIS
        val deadline = scope.launch(Dispatchers.IO) {
            delay(timeoutMs)
            if (answer.completeExceptionally(LinkRefusal("TIMEOUT", resources.getString(R.string.link_timeout))) && !slow) {
                // Closing the socket also releases a write blocked on a peer that stopped reading.
                runCatching { current.socket.close() }
            }
        }
        try {
            val frame = buildJsonObject {
                put("kind", "request")
                put("id", id)
                put("operation", operation)
                put("payload", payload)
            }.toString().encodeToByteArray()
            withContext(Dispatchers.IO) { writeFrame(current, frame) }
            return answer.await()
        } finally {
            deadline.cancel()
            pending.remove(id)
        }
    }

    private fun writeFrame(connection: Link, frame: ByteArray) {
        synchronized(connection.output) {
            connection.output.writeInt(frame.size)
            connection.output.write(frame)
            connection.output.flush()
        }
    }

    private fun answerReverse(connection: Link, id: Long, operation: String, payload: JsonObject) {
        connection.reverseRequests.launch {
            if (links.value !== connection) return@launch
            val response = try {
                reverseRequest(operation, payload, activityVisible.value)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                Log.w(TAG, "Frontend reverse request failed", failure)
                frontendError("INTERNAL_ERROR", "frontend operation failed")
            }
            val frame = buildJsonObject {
                put("kind", "reverse_response")
                put("id", id)
                put("payload", response)
            }.toString().encodeToByteArray()
            try {
                withContext(Dispatchers.IO) { writeFrame(connection, frame) }
            } catch (failure: IOException) {
                Log.w(TAG, "Cannot answer frontend reverse request", failure)
                runCatching { connection.socket.close() }
            }
        }
    }

    private fun acceptLoop(server: LocalServerSocket) {
        while (true) {
            val socket = runCatching { server.accept() }.getOrNull() ?: continue
            // Any process may connect to an abstract name; only root speaks for the module.
            if (runCatching { socket.peerCredentials.uid }.getOrNull() != 0) {
                runCatching { socket.close() }
                continue
            }
            val connected = runCatching { handshake(socket) }.getOrNull()
            if (connected == null) {
                runCatching { socket.close() }
                continue
            }
            synchronized(linkStateLock) {
                links.value = connected
                mutableConnected.value = true
                mutableGeneration.value += 1
            }
            scope.launch { refresh() }
            readLoop(connected)
        }
    }

    private fun handshake(socket: LocalSocket): Link {
        // A peer that never says hello must not hold the only accept loop.
        socket.soTimeout = HANDSHAKE_TIMEOUT_MILLIS
        val input = DataInputStream(socket.inputStream)
        val output = DataOutputStream(socket.outputStream)
        val hello = readFrame(input)
        require(
            (hello["protocol_version"] as? JsonPrimitive)?.intOrNull == PROTOCOL_VERSION &&
                (hello["role"] as? JsonPrimitive)?.contentOrNull == "harnessgeekd",
        )
        val reply = buildJsonObject {
            put("protocol_version", PROTOCOL_VERSION)
            put("role", "frontend")
            put("package", packageName)
        }.toString().encodeToByteArray()
        output.writeInt(reply.size)
        output.write(reply)
        output.flush()
        socket.soTimeout = 0
        return Link(socket, output)
    }

    /** Serves one connection until it ends; every request still waiting then fails. */
    private fun readLoop(current: Link) {
        val input = DataInputStream(current.socket.inputStream)
        try {
            while (true) {
                val frame = readFrame(input)
                // Any other kind breaks the link contract.
                when (frame.text("kind")) {
                    "response" -> {
                        val id = frame.text("id")?.toLongOrNull() ?: break
                        val payload = frame["payload"] as? JsonObject ?: break
                        pending.remove(id)?.complete(payload)
                    }
                    "event" -> {
                        val event = LinkEvent(
                            sessionId = frame.text("session_id"),
                            seq = frame.text("seq")?.toLongOrNull() ?: break,
                            event = frame.text("event") ?: break,
                            payload = frame["payload"] as? JsonObject ?: break,
                        )
                        // Backpressure briefly; if the UI still cannot drain, drop the link so it reconnects with a fresh snapshot (architecture.md §6).
                        var waited = 0L
                        var delivered = mutableEvents.tryEmit(event)
                        while (!delivered && links.value === current && !current.socket.isClosed && waited < EVENT_OVERFLOW_DROP_MILLIS) {
                            Thread.sleep(EVENT_RETRY_MILLIS)
                            waited += EVENT_RETRY_MILLIS
                            delivered = mutableEvents.tryEmit(event)
                        }
                        if (!delivered) break
                    }
                    "reverse_request" -> {
                        val id = frame.text("id")?.toLongOrNull()?.takeIf { it >= 0 } ?: break
                        val operation = frame.text("operation") ?: break
                        val payload = frame["payload"] as? JsonObject ?: break
                        answerReverse(current, id, operation, payload)
                    }
                    else -> break
                }
            }
        } catch (_: IOException) {
        } catch (_: IllegalArgumentException) {
        } finally {
            current.reverseRequests.cancel()
            runCatching { current.socket.close() }
            synchronized(linkStateLock) {
                if (links.compareAndSet(current, null)) {
                    mutableConnected.value = false
                    pending.values.forEach { it.completeExceptionally(LinkRefusal("DISCONNECTED", resources.getString(R.string.link_disconnected))) }
                    mutableDaemon.value = null
                    mutableState.value = ClientState.Connecting
                }
            }
        }
    }

    private suspend fun refresh() {
        val connection = links.value ?: return
        val status = runCatching { request("status", current = connection) }.getOrNull()
        if (links.value !== connection) return
        val reply = runCatching {
            submitOn(
                connection,
                buildJsonObject {
                    put("protocol_version", 1)
                    put("request_id", UUID.randomUUID().toString())
                    put("payload", buildJsonObject {
                        put("tool", "context")
                        put("action", "status")
                        put("input", buildJsonObject {})
                    })
                }.toString().encodeToByteArray(),
            )
        }.getOrNull()
        synchronized(linkStateLock) {
            if (links.value === connection) {
                // Keep the last valid DaemonStatus on transient status failures (e.g. RESOURCE_LIMIT);
                // true disconnects already clear mutableDaemon in readLoop's finally block.
                status?.let(::daemonStatus)?.let { mutableDaemon.value = it }
                if (reply != null || mutableState.value !is ClientState.Available) {
                    mutableState.value = resolveContextRefresh(reply)
                }
            }
        }
    }

    private fun daemonStatus(value: JsonObject): DaemonStatus? = runCatching {
        DaemonStatus(
            versionName = value.text("version_name")!!,
            versionCode = value.text("version_code")!!.toLong(),
            started = value.text("started") == "true",
            startFailure = (value["start_failure"] as? JsonObject)?.text("code"),
            moduleReady = value.text("module_ready") != "false",
        )
    }.getOrNull()

    private fun JsonObject.text(key: String): String? = (this[key] as? JsonPrimitive)?.contentOrNull

    private fun readFrame(input: DataInputStream): JsonObject {
        val length = input.readInt()
        require(length in 1..MAX_FRAME_BYTES)
        val body = ByteArray(length)
        input.readFully(body)
        val element: JsonElement = Json.parseToJsonElement(body.decodeToString())
        return element.jsonObject
    }

    companion object {
        const val BACKEND_NOT_CONNECTED = "BACKEND_NOT_CONNECTED"
        private const val VISIBILITY_OPERATION = "frontend.visibility"
        private const val TAG = "HarnessGeekLink"
        private const val PROTOCOL_VERSION = 1
        private const val MAX_FRAME_BYTES = 4 * 1024 * 1024
        private const val ABSENT_AFTER_MILLIS = 5_000L
        private const val WAKE_RETRY_MILLIS = 1_000L
        private const val REFRESH_MILLIS = 5_000L
        private const val HANDSHAKE_TIMEOUT_MILLIS = 5_000
        private const val EVENT_BUFFER = 1024
        private const val EVENT_RETRY_MILLIS = 5L
        private const val EVENT_OVERFLOW_DROP_MILLIS = 1_000L
    }
}
