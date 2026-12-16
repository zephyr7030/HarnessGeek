package com.harnessgeek.app

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import java.io.IOException
import java.util.Base64
import java.util.UUID
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.flow.updateAndGet
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonObjectBuilder
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

internal const val UPLOAD_CHUNK_BYTES = 512 * 1024
private const val TASK_POLL_MILLIS = 750L

internal interface ChatBackend {
    val generation: StateFlow<Long>
    val events: SharedFlow<LinkEvent>
    suspend fun call(operation: String, payload: JsonObject = JsonObject(emptyMap())): JsonObject
    suspend fun submit(envelope: ByteArray): ByteArray
}

internal interface AttachmentSource {
    fun describe(uri: android.net.Uri, image: Boolean): PendingAttachment
    suspend fun read(attachment: PendingAttachment): PreparedAttachment
}

internal sealed interface ChatEffect {
    data class Copy(val text: String) : ChatEffect
    data class OpenLink(val url: String) : ChatEffect
    data class ExportMarkdown(val markdown: String) : ChatEffect
    data class OpenDiff(val seqs: List<Long>) : ChatEffect
    data class AnswerOther(val callId: String) : ChatEffect
}

private fun JsonObject.isTaskActive(): Boolean = when (text("state")) {
    "created", "queued", "running" -> true
    else -> false
}

data class SessionSummary(
    val id: String,
    val title: String,
    val agent: String,
    val model: String?,
    val updatedMs: Long,
    /** `running`, `queued`, `waiting`, `failed`, `completed` or `idle`. */
    val state: String,
    val automated: Boolean,
    val readSeq: Long? = null,
)

data class ModelSpec(
    val name: String,
    val vision: Boolean,
    val thinking: String,
    val contextWindow: Long,
    val maxOutput: Long,
    val thinkingEnabled: Boolean = true,
) {
    val limitsValid: Boolean get() = maxOutput in 1 until contextWindow
    val limitsConflict: Boolean get() = contextWindow > 0 && maxOutput > 0 && !limitsValid
}

data class ProviderInfo(
    val name: String,
    val protocol: String,
    val baseUrl: String,
    val apiKeySet: Boolean,
    val models: List<ModelSpec>,
) {
    val availableModels: List<ModelSpec> get() = models.filter(ModelSpec::limitsValid)
}

/** What stops a message from being sent for lack of a model; each has a different place to fix it. */
enum class NoModelReason { NoProvider, NoModels, LimitsMissing }

data class AgentInfo(
    val name: String,
    val description: String,
    val model: String?,
    val builtin: Boolean,
)

/** The choices made for a conversation before its first message creates it. */
data class Draft(val agent: String? = null, val model: String? = null)

/** Text and files typed into a conversation's input and not sent yet. */
data class InputDraft(val text: String, val files: List<PendingAttachment>)

/** A message of the user being edited in the input, to be sent in its place; [later] messages go with it. */
data class Editing(val seq: Long, val text: String, val later: Int, val draft: String = text)

/** One entry of a folder on the phone, as the daemon lists it for the file picker. */
data class FolderEntry(val name: String, val folder: Boolean, val size: Long?, val modifiedMs: Long?)

data class Folder(val path: String, val entries: List<FolderEntry>, val next: JsonObject?)

data class ChatState(
    val sessions: List<SessionSummary> = emptyList(),
    val providers: List<ProviderInfo> = emptyList(),
    val agents: List<AgentInfo> = emptyList(),
    val defaultModel: String? = null,
    /** The open conversation; null is a new one that has no session yet. */
    val sessionId: String? = null,
    val timeline: Timeline = Timeline(),
    val rawRecords: List<JsonObject> = emptyList(),
    val loading: Boolean = false,
    val more: Boolean = false,
    val draft: Draft = Draft(),
    /** True once the agent data has been read from a connected daemon. */
    val loaded: Boolean = false,
    /** Which conversation currently has a send/upload in flight. */
    val sendingKey: Int? = null,
    /**
     * WebView snapshot synchronization generation: increments on conversation switch,
     * reconnect resync, or overflow recovery so stale page messages are dropped.
     */
    val view: Int = 0,
    /**
     * UI conversation identity: increments only when switching/starting/closing a conversation,
     * never on reconnect resync, so input drafts, file picker and modals survive reconnects.
     */
    val conversationKey: Int = 0,
    /** The message being edited in the input, if any. */
    val editing: Editing? = null,
    val imageRevision: Long = 0,
    val focusInputTick: Int = 0,
    val regeneratingSeq: Long? = null,
    val summaryDialogText: String? = null,
) {
    val sending: Boolean get() = sendingKey == conversationKey
    val session: SessionSummary? get() = sessions.firstOrNull { it.id == sessionId }
    val emptyNewChat: Boolean get() = sessionId == null && timeline.records.isEmpty() && timeline.pending.isEmpty() && !sending

    val agentName: String get() = session?.agent ?: draft.agent ?: DEFAULT_AGENT

    val agent: AgentInfo? get() = agents.firstOrNull { it.name == agentName }

    /** The `provider/model` the next turn uses, resolved as the daemon does. */
    val modelRef: String?
        get() = (if (session != null) session?.model else draft.model)
            ?: agent?.model
            ?: defaultModel
            ?: providers.firstNotNullOfOrNull { provider -> provider.availableModels.firstOrNull()?.let { "${provider.name}/${it.name}" } }

    val model: ModelSpec?
        get() {
            val (provider, name) = modelRef?.split('/', limit = 2)?.takeIf { it.size == 2 } ?: return null
            return providers.firstOrNull { it.name == provider }?.availableModels?.firstOrNull { it.name == name }
        }

    val running: Boolean get() = session?.state == "running" || session?.state == "queued"
    val waiting: Boolean get() = session?.state == "waiting" || timeline.openQuestion() != null
    val canEditMessage: Boolean get() = !running && !waiting

    /** Why no model can be chosen, or null when one can. The only derivation of "has a model". */
    val noModelReason: NoModelReason?
        get() = when {
            providers.isEmpty() -> NoModelReason.NoProvider
            providers.all { provider -> provider.models.isEmpty() } -> NoModelReason.NoModels
            providers.none { provider -> provider.availableModels.isNotEmpty() } -> NoModelReason.LimitsMissing
            else -> null
        }

    val hasModel: Boolean get() = noModelReason == null

    /**
     * The models the latest conversations used, newest first, for the top of the model sheet
     * once more than [RECENT_THRESHOLD] models are offered (ui.md §2.2). Read from the
     * conversations themselves, so no other record of use exists.
     */
    val recentModels: List<String>
        get() {
            val offered = providers.flatMapTo(LinkedHashSet()) { provider -> provider.availableModels.map { "${provider.name}/${it.name}" } }
            if (offered.size <= RECENT_THRESHOLD) return emptyList()
            return sessions.asSequence()
                .filterNot { it.automated }
                .sortedByDescending { it.updatedMs }
                .mapNotNull { session -> session.model ?: agents.firstOrNull { it.name == session.agent }?.model ?: defaultModel }
                .filter { it in offered }
                .distinct()
                .take(RECENT_COUNT)
                .toList()
        }

    companion object {
        const val DEFAULT_AGENT = "geek"
        const val RECENT_THRESHOLD = 5
        const val RECENT_COUNT = 3
    }
}

/** The conversation page and drawer: the daemon owns every fact shown here (architecture.md §6). */
class ChatViewModel internal constructor(
    private val connection: ChatBackend,
    private val attachments: AttachmentSource,
    private val taskPollMillis: Long = TASK_POLL_MILLIS,
    customScope: CoroutineScope? = null,
) : ViewModel() {
    constructor(connection: DaemonConnection, attachments: AttachmentReader) :
        this(connection as ChatBackend, attachments as AttachmentSource)

    private val scope: CoroutineScope = customScope ?: viewModelScope
    private val mutableState = MutableStateFlow(ChatState())
    val state: StateFlow<ChatState> = mutableState.asStateFlow()
    private val sessionImages = SessionImageReader(connection)

    private val mutableMessages = Channel<String>(Channel.BUFFERED)
    private val mutableWebEvents = MutableSharedFlow<JsonObject>(extraBufferCapacity = 512)
    private val mutableEffects = Channel<ChatEffect>(Channel.BUFFERED)

    /** Refusals and failures to show once, as the daemon worded them. */
    val messages: Flow<String> = mutableMessages.receiveAsFlow()

    internal val webEvents: SharedFlow<JsonObject> = mutableWebEvents.asSharedFlow()
    internal val effects: Flow<ChatEffect> = mutableEffects.receiveAsFlow()

    // Replay the current uncommitted sequence when the page is recreated. The page owns
    // assembly of the displayed text, thinking and tools.
    private val streamReplay = ArrayList<LinkEvent>()
    private var retryReceivedAt = 0L

    internal fun buildWebSyncMessages(snapshot: ChatState): List<JsonObject> = buildList {
        add(
            WebBridgeMessages.session(
                generation = snapshot.view,
                sessionId = snapshot.sessionId,
                state = snapshot.session?.state ?: "idle",
                records = snapshot.rawRecords,
                hasOlder = snapshot.more,
            ),
        )
        if (snapshot.timeline.pending.isNotEmpty() || snapshot.sending) {
            add(WebBridgeMessages.streamPending(snapshot.view, snapshot.timeline.pending, snapshot.sending))
        }
        if (streamReplay.firstOrNull()?.seq?.let { it > snapshot.timeline.lastSeq } == true) {
            streamReplay.forEach { add(streamMessage(snapshot.view, it)) }
        }
    }

    internal suspend fun readSessionImage(sessionId: String, seq: Long, index: Int): SessionImageBytes {
        val current = state.value
        if (current.sessionId != sessionId) return SessionImageBytes.NotFound
        val result = sessionImages.readThumbnail(sessionId, seq, index)
        return if (state.value.view == current.view) result else SessionImageBytes.NotFound
    }

    internal suspend fun rawRecord(seq: Long): JsonObject? {
        val id = state.value.sessionId ?: return null
        return runCatching {
            connection.call("session.record", buildJsonObject { put("id", id); put("seq", seq) })
        }.onFailure(::report).getOrNull()
    }

    private var snapshotJob: Job? = null
    private var historyJob: Job? = null
    private var sessionsReloadSeq = 0L
    private var configReloadSeq = 0L
    private val taskWatchJobs = mutableMapOf<String, Job>()

    private class SnapshotLoad(val id: String, val view: Int) {
        val events = ArrayList<LinkEvent>()
    }

    private var snapshotLoad: SnapshotLoad? = null
    private var chatVisible = false
    private var markReadSent: Pair<String, Long>? = null
    /** What the user typed but did not send, per conversation (`null`: the new one). */
    private val inputDrafts = mutableMapOf<String?, InputDraft>()
    private var pendingIds = 0L
    /** Sessions being compacted from the drawer: what to say when each ends, and from which reload on. */
    private val compacting = mutableMapOf<String, Pair<String, Long>>()

    private var webResyncScheduled = false

    /** Single ordered dispatch gate to the WebView; overflows trigger a full generation resync instead of silent drops. */
    private fun emitWeb(message: JsonObject) {
        if (mutableWebEvents.tryEmit(message)) return
        if (webResyncScheduled) return
        webResyncScheduled = true
        scope.launch {
            webResyncScheduled = false
            // Cancel any in-flight snapshot load whose view is being bumped so loading cannot deadlock.
            cancelHistory()
            val bumped = mutableState.updateAndGet { it.copy(view = it.view + 1, loading = false) }
            buildWebSyncMessages(bumped).forEach { mutableWebEvents.emit(it) }
        }
    }

    init {
        scope.launch {
            connection.generation.collect { generation ->
                if (generation > 0) {
                    streamReplay.clear()
                    stopTaskWatches()
                    markReadSent = null
                    refreshImages()
                    val openId = state.value.sessionId
                    if (openId != null) {
                        // Keep the current WebView content visible while the fresh snapshot loads in parallel,
                        // and start buffering live events immediately via snapshotLoad (no blank flash).
                        mutableState.update { it.copy(view = it.view + 1) }
                        loadSnapshot(openId)
                    }
                    scope.launch { reloadAll() }
                }
            }
        }
        scope.launch { connection.events.collect(::onEvent) }
    }

    override fun onCleared() {
        stopTaskWatches()
    }

    /** Tracks whether the conversation screen is foregrounded for marking finished runs read (architecture.md §6). */
    fun setVisible(visible: Boolean) {
        chatVisible = visible
        if (visible) maybeMarkRead()
    }

    private fun maybeMarkRead() {
        if (!chatVisible) return
        val current = state.value
        val id = current.sessionId ?: return
        if (current.loading) return
        val seq = current.timeline.lastSeq
        if (seq <= 0L) return
        val summary = current.session
        val needsMark = summary?.readSeq?.let { seq > it }
            ?: (summary?.state == "completed" || summary?.state == "failed")
        if (!needsMark) return
        val target = id to seq
        if (markReadSent == target) return
        markReadSent = target
        scope.launch {
            runCatching {
                connection.call("session.mark_read", buildJsonObject { put("id", id); put("seq", seq) })
            }.onFailure {
                if (markReadSent == target) markReadSent = null
            }
        }
    }

    private fun onEvent(event: LinkEvent) {
        if (event.sessionId == null) {
            when (event.event) {
                "sessions_changed" -> scope.launch { reloadSessions() }
                "session_blobs_changed" -> refreshImages()
                "error" -> {
                    // Only a failed compaction ends one; a queued message that failed after it did not.
                    if (event.payload.text("operation") == "compact") event.payload.text("session_id")?.let(compacting::remove)
                    event.payload.text("reason")?.let { mutableMessages.trySend(it) }
                }
            }
            return
        }
        if (event.sessionId != state.value.sessionId) return
        snapshotLoad?.takeIf { it.id == event.sessionId && it.view == state.value.view }?.let {
            it.events += event
            return
        }
        apply(event)
    }

    private fun refreshImages() {
        val next = mutableState.updateAndGet { it.copy(imageRevision = it.imageRevision + 1) }
        emitWeb(WebBridgeMessages.imagesChanged(next.view))
    }

    private fun apply(event: LinkEvent) {
        if (event.event == "delta" || event.event == "retry") {
            val current = state.value
            if (event.seq <= current.timeline.lastSeq) return
            if (event.event == "retry" || streamReplay.lastOrNull()?.let { it.seq != event.seq || it.event != "delta" } == true) {
                streamReplay.clear()
            }
            if (event.event == "retry") retryReceivedAt = System.nanoTime()
            streamReplay += event
            emitWeb(streamMessage(current.view, event))
            return
        }
        val outgoing = ArrayList<JsonObject>(2)
        mutableState.update { current ->
            outgoing.clear()
            when (event.event) {
                "record" -> {
                    val parsed = Records.parse(event.payload) ?: return@update current
                    val timeline = current.timeline.withRecord(parsed)
                    if (timeline === current.timeline) return@update current
                    val nextRaw = if (parsed.body is RecordBody.Rewind) {
                        current.rawRecords.filter { (it.long("seq") ?: 0L) <= parsed.body.toSeq }
                    } else {
                        current.rawRecords + event.payload
                    }
                    outgoing += WebBridgeMessages.records(current.view, listOf(event.payload))
                    if (timeline.pending != current.timeline.pending) {
                        outgoing += WebBridgeMessages.streamPending(current.view, timeline.pending, current.sending)
                    }
                    current.copy(timeline = timeline, rawRecords = nextRaw)
                }
                else -> current
            }
        }
        discardCommittedStream(state.value.timeline.lastSeq)
        outgoing.forEach { emitWeb(it) }
        if (event.event == "record") maybeMarkRead()
    }

    private fun streamMessage(view: Int, event: LinkEvent): JsonObject {
        val payload = event.payload
        return if (event.event == "retry") {
            val elapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - retryReceivedAt)
            WebBridgeMessages.streamRetry(
                view,
                payload.long("attempt")?.toInt() ?: 1,
                ((payload.long("delay_ms") ?: 0L) - elapsedMs).coerceAtLeast(0),
                payload.text("cause"),
                payload.text("message"),
            )
        } else {
            WebBridgeMessages.streamDelta(view, event.seq, payload.text("kind").orEmpty(), payload.text("text"), payload.text("tool"))
        }
    }

    private fun discardCommittedStream(lastSeq: Long) {
        if (streamReplay.firstOrNull()?.seq?.let { it <= lastSeq } == true) streamReplay.clear()
    }

    fun refresh() {
        scope.launch { reloadAll() }
    }

    private suspend fun reloadAll() {
        val requestSeq = ++configReloadSeq
        reloadSessions()
        try {
            val providers = connection.call("providers.get")
            val agents = connection.call("agents.list")
            val settings = connection.call("settings.get")
            if (requestSeq != configReloadSeq) return
            mutableState.update {
                it.copy(
                    providers = parseProviders(providers),
                    agents = parseAgents(agents),
                    defaultModel = (settings["settings"] as? JsonObject)?.text("default_model"),
                    loaded = true,
                )
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            if (requestSeq == configReloadSeq) report(failure)
        }
    }

    private suspend fun reloadSessions() {
        val requestSeq = ++sessionsReloadSeq
        val reply = try {
            connection.call("sessions.list")
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            if (requestSeq == sessionsReloadSeq) report(failure)
            return
        }
        if (requestSeq != sessionsReloadSeq) return
        val sessions = parseSessions(reply)
        val liveIds = sessions.mapTo(HashSet()) { it.id }
        inputDrafts.keys.removeAll { it != null && it !in liveIds }
        compacting.entries.filter { (id, entry) ->
            requestSeq > entry.second && sessions.none { it.id == id && (it.state == "running" || it.state == "queued") }
        }.forEach { (id, entry) ->
            compacting.remove(id)
            val session = sessions.firstOrNull { it.id == id } ?: return@forEach
            notice(entry.first.format(session.title.ifEmpty { id }))
        }
        val previous = state.value
        val next = mutableState.updateAndGet { current ->
            // A session deleted elsewhere closes here too.
            if (current.sessionId != null && sessions.none { it.id == current.sessionId }) {
                current.copy(
                    sessions = sessions,
                    sessionId = null,
                    timeline = Timeline(),
                    rawRecords = emptyList(),
                    more = false,
                    loading = false,
                    draft = Draft(),
                    view = current.view + 1,
                    conversationKey = current.conversationKey + 1,
                    editing = null,
                    regeneratingSeq = null,
                    summaryDialogText = null,
                )
            } else {
                val updated = current.copy(sessions = sessions)
                if (updated.editing != null && !updated.canEditMessage) updated.copy(editing = null) else updated
            }
        }
        if (next.view != previous.view) {
            cancelHistory()
            streamReplay.clear()
            stopTaskWatches()
            emitWeb(WebBridgeMessages.session(next.view, null, "idle", emptyList(), false))
        } else if (next.sessionId != null && next.session?.state != previous.session?.state) {
            emitWeb(WebBridgeMessages.streamState(next.view, next.session?.state ?: "idle"))
        }
        maybeMarkRead()
    }

    fun open(id: String) {
        if (id == state.value.sessionId) return
        streamReplay.clear()
        stopTaskWatches()
        mutableState.update {
            it.copy(
                sessionId = id,
                timeline = Timeline(),
                rawRecords = emptyList(),
                more = false,
                draft = Draft(),
                view = it.view + 1,
                conversationKey = it.conversationKey + 1,
                editing = null,
                regeneratingSeq = null,
                summaryDialogText = null,
            )
        }
        // Do not emit an empty session frame before loadSnapshot; native loading covers the fetch
        // and the single real session frame avoids full-page entry animation replay.
        loadSnapshot(id)
    }

    suspend fun newChat(alreadyNew: String, beforeChange: suspend () -> Unit = {}): Boolean {
        val current = state.value
        if (current.emptyNewChat) {
            notice(alreadyNew)
            mutableState.update { it.copy(focusInputTick = it.focusInputTick + 1) }
            return false
        }
        beforeChange()
        if (state.value.view != current.view) return false
        cancelHistory()
        streamReplay.clear()
        stopTaskWatches()
        val next = mutableState.updateAndGet {
            it.copy(
                sessionId = null,
                timeline = Timeline(),
                rawRecords = emptyList(),
                more = false,
                loading = false,
                draft = Draft(),
                view = it.view + 1,
                conversationKey = it.conversationKey + 1,
                editing = null,
                focusInputTick = it.focusInputTick + 1,
                regeneratingSeq = null,
                summaryDialogText = null,
            )
        }
        emitWeb(WebBridgeMessages.session(next.view, null, "idle", emptyList(), false))
        return true
    }

    /** Puts the user message at [seq] into the input to be edited and sent in its place. */
    fun startEdit(generation: Int, seq: Long, text: String) {
        val current = state.value
        if (generation != current.view || !current.canEditMessage) return
        mutableState.update { it.copy(editing = Editing(seq, text, turnsAfter(seq))) }
    }

    fun cancelEdit() {
        mutableState.update { it.copy(editing = null) }
    }

    /** Says something once, as a refusal is said. */
    fun notice(text: String) {
        mutableMessages.trySend(text)
    }

    /** One folder on the phone for the file picker, read by the daemon as root. */
    suspend fun listFolder(path: String, after: JsonObject? = null): Result<Folder> = runCatching {
        val reply = connection.call("files.list", buildJsonObject {
            put("path", path)
            after?.let { put("after", it) }
        })
        Folder(
            path = reply.text("path") ?: path,
            entries = (reply["entries"] as? JsonArray).orEmpty().mapNotNull { element ->
                val value = element as? JsonObject ?: return@mapNotNull null
                FolderEntry(
                    name = value.text("name") ?: return@mapNotNull null,
                    folder = value.bool("dir") ?: false,
                    size = value.long("size"),
                    modifiedMs = value.long("modified_ms"),
                )
            },
            next = reply.obj("next"),
        )
    }

    fun takeInputDraft(id: String?): InputDraft = inputDrafts.remove(id) ?: InputDraft("", emptyList())

    fun keepInputDraft(id: String?, draft: InputDraft) {
        if (draft.text.isBlank() && draft.files.isEmpty()) inputDrafts.remove(id) else inputDrafts[id] = draft
    }

    /** Drops what was sent from a conversation's kept draft, which the input left behind if it closed meanwhile. */
    private fun forgetSent(id: String?, sent: InputDraft) {
        val kept = inputDrafts[id] ?: return
        keepInputDraft(id, InputDraft(if (kept.text.trim() == sent.text) "" else kept.text, kept.files - sent.files.toSet()))
    }

    private fun cancelHistory() {
        snapshotLoad = null
        snapshotJob?.cancel()
        historyJob?.cancel()
    }

    private fun loadSnapshot(id: String) {
        cancelHistory()
        val owner = SnapshotLoad(id, state.value.view)
        snapshotLoad = owner
        mutableState.update { it.copy(loading = true) }
        snapshotJob = scope.launch {
            val reply = runCatching { connection.call("session.snapshot", idPayload(id)) }
            if (snapshotLoad !== owner || state.value.view != owner.view || state.value.sessionId != owner.id) return@launch
            reply.onSuccess { snapshot ->
                val rawArray = (snapshot["records"] as? JsonArray).orEmpty().mapNotNull { it as? JsonObject }
                val records = rawArray.mapNotNull(Records::parse)
                // Messages sent from here before the snapshot stay until their records arrive,
                // unless the session is already settled and no longer running/waiting/sending.
                val current = state.value
                val keepPending = current.running || current.waiting || current.sending
                var timeline = Timeline(pending = if (keepPending) current.timeline.pending else emptyList())
                records.forEach { timeline = timeline.withRecord(it) }
                timeline = timeline.copy(lastSeq = snapshot.long("seq") ?: timeline.lastSeq)
                val keptSeqs = timeline.records.mapTo(HashSet()) { it.seq }
                val rawKept = rawArray.filter { (it.long("seq") ?: 0L) in keptSeqs }
                val updated = mutableState.updateAndGet {
                    it.copy(
                        timeline = timeline,
                        rawRecords = rawKept,
                        more = snapshot.bool("more") ?: false,
                        loading = false,
                    )
                }
                discardCommittedStream(updated.timeline.lastSeq)
                buildWebSyncMessages(updated).forEach { emitWeb(it) }
                maybeMarkRead()
                snapshotLoad = null
                owner.events.forEach(::apply)
            }.onFailure { failure ->
                if (failure is CancellationException) throw failure
                snapshotLoad = null
                mutableState.update { it.copy(loading = false) }
                report(failure)
            }
        }
    }

    fun loadOlder(generation: Int, beforeSeq: Long) {
        val current = state.value
        if (generation != current.view || beforeSeq != current.timeline.firstSeq) return
        val id = current.sessionId ?: return
        val before = current.timeline.firstSeq ?: return
        val view = current.view
        if (!current.more || current.loading) return
        mutableState.update { it.copy(loading = true) }
        historyJob = scope.launch {
            runCatching {
                connection.call("session.snapshot", buildJsonObject { put("id", id); put("before_seq", before) })
            }.onSuccess { page ->
                val rawPage = (page["records"] as? JsonArray).orEmpty().mapNotNull { it as? JsonObject }
                val older = rawPage.mapNotNull(Records::parse)
                var rawKept: List<JsonObject>? = null
                var hasMore = false
                // A page for a conversation since left, or reopened, belongs to nothing here.
                mutableState.update {
                    rawKept = null
                    if (it.sessionId != id || it.view != view) it
                    else {
                        val updatedTimeline = it.timeline.withOlder(older)
                        val addedCount = updatedTimeline.records.size - it.timeline.records.size
                        val addedSeqs = updatedTimeline.records.take(addedCount).mapTo(HashSet()) { r -> r.seq }
                        val keptRawOlder = rawPage.filter { obj -> (obj.long("seq") ?: 0L) in addedSeqs }
                        rawKept = keptRawOlder
                        hasMore = page.bool("more") ?: false
                        it.copy(
                            timeline = updatedTimeline,
                            rawRecords = keptRawOlder + it.rawRecords,
                            more = hasMore,
                            loading = false,
                        )
                    }
                }
                rawKept?.let { kept ->
                    emitWeb(WebBridgeMessages.older(view, kept, hasMore))
                }
            }.onFailure {
                if (it is CancellationException) throw it
                if (state.value.sessionId == id && state.value.view == view) {
                    mutableState.update { state -> state.copy(loading = false) }
                    report(it)
                }
            }
        }
    }

    /**
     * Sends a message with its attachments; a new conversation is created first with the draft's
     * choices. [sent] runs once the daemon has accepted it, so a failure keeps the input. It goes
     * to the conversation open when it was sent, even if the user has opened another since.
     */
    fun send(text: String, files: List<PendingAttachment>, sent: () -> Unit) {
        val current = state.value
        if (current.sending) return
        // The message shows at once; its record takes its place once the daemon writes it.
        val message = PendingMessage(
            id = ++pendingIds,
            text = text,
            attachments = files.map { it.path ?: it.name },
            afterSeq = current.timeline.lastSeq,
            interjection = current.running,
        )
        val queuedState = mutableState.updateAndGet {
            it.copy(sendingKey = current.conversationKey, timeline = it.timeline.withPending(message))
        }
        emitWeb(WebBridgeMessages.streamPending(queuedState.view, queuedState.timeline.pending, queuedState.sending))
        scope.launch {
            runCatching {
                val prepared = files.filter { it.path == null }.map { attachments.read(it) }
                val id = current.sessionId ?: createSession(current.draft, current.conversationKey)
                // A file picked on the phone goes by its path; anything else is uploaded.
                val names = prepared.map { upload(id, it) } + files.mapNotNull { it.path }
                connection.call(
                    "chat.send",
                    buildJsonObject {
                        put("id", id)
                        put("text", text)
                        if (names.isNotEmpty()) put("attachments", JsonArray(names.map(::JsonPrimitive)))
                    },
                )
                id
            }.onSuccess { id ->
                forgetSent(current.sessionId, InputDraft(text, files))
                if (id != current.sessionId) forgetSent(id, InputDraft(text, files))
                if (state.value.conversationKey == current.conversationKey) scrollToBottom(state.value.view)
                sent()
            }.onFailure { failure ->
                report(failure)
                val failedState = mutableState.updateAndGet {
                    if (it.conversationKey == current.conversationKey) it.copy(timeline = it.timeline.withoutPending(message.id)) else it
                }
                if (failedState.conversationKey == current.conversationKey) {
                    emitWeb(
                        WebBridgeMessages.streamPending(failedState.view, failedState.timeline.pending, failedState.sending),
                    )
                }
            }
            val doneState = mutableState.updateAndGet {
                if (it.sendingKey == current.conversationKey) it.copy(sendingKey = null) else it
            }
            if (doneState.conversationKey == current.conversationKey) {
                emitWeb(
                    WebBridgeMessages.streamPending(doneState.view, doneState.timeline.pending, doneState.sending),
                )
            }
        }
    }

    /** Uploads one attachment in chunks small enough for a link frame; returns its name. */
    private suspend fun upload(id: String, file: PreparedAttachment): String {
        val upload = connection.call("attachments.begin", buildJsonObject { put("id", id); put("name", file.name); put("image", file.image) })
            .text("upload") ?: throw IOException("the daemon returned no upload name")
        var offset = 0
        while (offset < file.bytes.size) {
            val end = minOf(offset + UPLOAD_CHUNK_BYTES, file.bytes.size)
            val data = Base64.getEncoder().encodeToString(file.bytes.copyOfRange(offset, end))
            connection.call(
                "attachments.append",
                buildJsonObject {
                    put("id", id)
                    put("upload", upload)
                    put("offset", offset)
                    put("data", data)
                },
            )
            offset = end
        }
        return connection.call("attachments.finish", buildJsonObject { put("id", id); put("upload", upload) })
            .text("name") ?: upload
    }

    /** Updates the in-progress edited message draft so configuration changes never discard edits. */
    fun updateEditDraft(text: String) {
        mutableState.update { current ->
            val active = current.editing ?: return@update current
            if (active.draft == text) current else current.copy(editing = active.copy(draft = text))
        }
    }

    /** Replaces the user message at [seq] and everything after it with [text]; [done] tells whether the daemon took it. */
    fun edit(seq: Long, text: String, done: (Boolean) -> Unit = {}) {
        val current = state.value
        if (!current.canEditMessage || current.sending) return done(false)
        val conversationKey = current.conversationKey
        val view = current.view
        mutableState.update { it.copy(sendingKey = conversationKey) }
        sessionCall("chat.edit", { ok ->
            mutableState.update { if (it.sendingKey == conversationKey) it.copy(sendingKey = null) else it }
            if (ok) scrollToBottom(view)
            val stillSameEdit = state.value.conversationKey == conversationKey && state.value.editing?.seq == seq
            done(ok && stillSameEdit)
        }) {
            put("seq", seq)
            put("text", text)
        }
    }

    /** How many of the user's later messages an edit or a regeneration from [seq] would remove. */
    fun turnsAfter(seq: Long): Int = state.value.timeline.records.count { record ->
        val body = record.body
        record.seq > seq &&
            body is RecordBody.User &&
            body.answersCall == null &&
            body.source != "continuation"
    }

    /** Runs the turn of the reply at [seq] again, with [model] when one is chosen. */
    fun regenerate(seq: Long, model: String?) {
        val current = state.value
        if (current.running || current.sending) return
        val conversationKey = current.conversationKey
        val view = current.view
        mutableState.update { it.copy(sendingKey = conversationKey) }
        sessionCall("chat.regenerate", { ok ->
            mutableState.update { if (it.sendingKey == conversationKey) it.copy(sendingKey = null) else it }
            if (ok) scrollToBottom(view)
        }) {
            put("seq", seq)
            model?.let { put("model", it) }
        }
    }

    fun describe(uri: android.net.Uri, image: Boolean): PendingAttachment = attachments.describe(uri, image)

    private suspend fun createSession(draft: Draft, conversationKey: Int): String {
        val reply = connection.call(
            "sessions.create",
            buildJsonObject {
                draft.agent?.let { put("agent", it) }
                draft.model?.let { put("model", it) }
            },
        )
        val id = reply.text("id") ?: throw IOException("the daemon returned no session id")
        reloadSessions()
        // The user may have left the new conversation meanwhile: then it only joins the list.
        var stayed = false
        mutableState.update {
            stayed = it.conversationKey == conversationKey
            if (stayed) it.copy(sessionId = id, timeline = Timeline(pending = it.timeline.pending), draft = Draft()) else it
        }
        if (stayed) loadSnapshot(id)
        return id
    }

    /** Answers the question [callId]; the daemon refuses it once another question is the open one. */
    fun answer(text: String, callId: String?, done: (Boolean) -> Unit = {}) {
        val current = state.value
        if (current.sending) return done(false)
        val conversationKey = current.conversationKey
        val view = current.view
        mutableState.update { it.copy(sendingKey = conversationKey) }
        sessionCall("chat.answer", { ok ->
            mutableState.update { if (it.sendingKey == conversationKey) it.copy(sendingKey = null) else it }
            if (ok) scrollToBottom(view)
            done(ok)
        }) {
            put("text", text)
            callId?.let { put("call_id", it) }
        }
    }

    private fun scrollToBottom(view: Int) {
        if (state.value.view == view) emitWeb(WebBridgeMessages.scrollToBottom(view))
    }

    fun stop() = sessionCall("chat.stop")

    internal suspend fun commandTask(taskId: String, cancel: Boolean = false): JsonObject {
        val request = buildJsonObject {
            put("protocol_version", 1)
            put("request_id", UUID.randomUUID().toString())
            put("payload", buildJsonObject {
                put("tool", "task_control")
                put("action", if (cancel) "cancel" else "get")
                put("input", buildJsonObject { put("task_id", taskId) })
            })
        }
        val reply = Json.parseToJsonElement(connection.submit(request.toString().encodeToByteArray()).decodeToString()) as JsonObject
        return reply.obj("result") ?: throw LinkRefusal(
            reply.obj("error")?.text("code") ?: "INTERNAL_ERROR",
            reply.obj("error")?.text("message").orEmpty(),
        )
    }

    fun expandTool(generation: Int, seq: Long) {
        if (generation != state.value.view) return
        scope.launch {
            val recordJson = rawRecord(seq) ?: return@launch
            if (state.value.view == generation) {
                emitWeb(WebBridgeMessages.toolResult(generation, seq, recordJson))
            }
        }
    }

    fun watchTask(generation: Int, taskId: String) {
        if (generation != state.value.view) return
        taskWatchJobs.remove(taskId)?.cancel()
        taskWatchJobs[taskId] = scope.launch {
            try {
                while (isActive && state.value.view == generation) {
                    val task = commandTask(taskId)
                    if (state.value.view != generation) break
                    emitWeb(WebBridgeMessages.taskOutput(generation, taskId, task))
                    if (!task.isTaskActive()) break
                    delay(taskPollMillis)
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                if (state.value.view == generation) {
                    emitWeb(
                        WebBridgeMessages.taskOutput(
                            generation,
                            taskId,
                            buildJsonObject { put("error", failureText(error)) },
                        ),
                    )
                }
            }
        }
    }

    fun unwatchTask(generation: Int, taskId: String) {
        if (generation != state.value.view) return
        taskWatchJobs.remove(taskId)?.cancel()
    }

    fun cancelTask(generation: Int, taskId: String) {
        if (generation != state.value.view) return
        scope.launch {
            try {
                val task = commandTask(taskId, cancel = true)
                if (state.value.view == generation) {
                    emitWeb(WebBridgeMessages.taskOutput(generation, taskId, task))
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                if (state.value.view == generation) {
                    emitWeb(
                        WebBridgeMessages.taskOutput(
                            generation,
                            taskId,
                            buildJsonObject { put("error", failureText(error)) },
                        ),
                    )
                }
            }
        }
    }

    fun stopTaskWatches() {
        taskWatchJobs.values.forEach { it.cancel() }
        taskWatchJobs.clear()
    }

    fun requestRegenerate(generation: Int, seq: Long, noModelNotice: (NoModelReason) -> String) {
        val current = state.value
        if (generation != current.view || current.running) return
        if (current.hasModel) {
            mutableState.update { it.copy(regeneratingSeq = seq) }
        } else {
            current.noModelReason?.let { notice(noModelNotice(it)) }
        }
    }

    fun dismissRegenerate() {
        mutableState.update { it.copy(regeneratingSeq = null) }
    }

    fun exportReply(generation: Int, seq: Long) {
        val current = state.value
        if (generation != current.view) return
        val local = (current.timeline.records.firstOrNull { it.seq == seq }?.body as? RecordBody.Assistant)?.text
        if (local != null) {
            mutableEffects.trySend(ChatEffect.ExportMarkdown(local))
            return
        }
        scope.launch {
            val raw = rawRecord(seq) ?: return@launch
            if (state.value.view != generation) return@launch
            val text = (Records.parse(raw)?.body as? RecordBody.Assistant)?.text ?: return@launch
            mutableEffects.trySend(ChatEffect.ExportMarkdown(text))
        }
    }

    fun answerOption(generation: Int, callId: String, option: String) {
        if (generation != state.value.view) return
        answer(option, callId)
    }

    fun requestAnswerOther(generation: Int, callId: String) {
        if (generation != state.value.view) return
        mutableEffects.trySend(ChatEffect.AnswerOther(callId))
    }

    fun retry(generation: Int) {
        val current = state.value
        if (generation != current.view || current.running) return
        sessionCall("chat.retry")
    }

    fun copyText(text: String) {
        mutableEffects.trySend(ChatEffect.Copy(text))
    }

    fun openLink(url: String) {
        mutableEffects.trySend(ChatEffect.OpenLink(url))
    }

    fun openDiff(generation: Int, seq: Long) {
        val current = state.value
        if (generation != current.view) return
        mutableEffects.trySend(ChatEffect.OpenDiff(resolveDiffSeqs(current.timeline.records, seq)))
    }

    fun openSummary(generation: Int, seq: Long) {
        val current = state.value
        if (generation != current.view) return
        val summary = current.timeline.records
            .firstOrNull { it.seq == seq }
            ?.let { it.body as? RecordBody.Summary }
            ?.text
            ?: return
        mutableState.update { it.copy(summaryDialogText = summary) }
    }

    fun dismissSummary() {
        mutableState.update { it.copy(summaryDialogText = null) }
    }

    fun rename(id: String, title: String, done: (Boolean) -> Unit) =
        call("sessions.rename", buildJsonObject { put("id", id); put("title", title) }, done)

    /**
     * Compacts [id]; says [started] once the daemon takes it and [done] (with the title) when the
     * session stops running. A failure is said by the daemon's error event instead.
     */
    fun compact(id: String, started: String, done: String) = call("sessions.compact", idPayload(id)) { accepted ->
        if (accepted) {
            // Only a list read after this point can show the compaction finished.
            compacting[id] = done to sessionsReloadSeq
            notice(started)
        }
    }

    fun delete(id: String) {
        inputDrafts.remove(id)
        call("sessions.delete", idPayload(id))
    }

    fun chooseModel(reference: String) = configure(Draft(model = reference)) { put("model", reference) }

    fun chooseAgent(name: String) = configure(Draft(agent = name)) { put("agent", name) }

    private fun configure(change: Draft, fields: JsonObjectBuilder.() -> Unit) {
        val id = state.value.sessionId
        if (id == null) {
            mutableState.update {
                it.copy(
                    draft = Draft(
                        agent = change.agent ?: it.draft.agent,
                        model = change.model ?: it.draft.model,
                    ),
                )
            }
            return
        }
        call("sessions.configure", buildJsonObject { put("id", id); fields() })
    }

    /**
     * One record of the open conversation, such as the full output or diff behind a preview;
     * the page that asked shows a failure itself.
     */
    suspend fun record(seq: Long): Result<Record?> {
        val id = state.value.sessionId ?: return Result.success(null)
        return record(id, seq)
    }

    suspend fun record(sessionId: String, seq: Long): Result<Record?> = runCatching {
        connection.call("session.record", buildJsonObject { put("id", sessionId); put("seq", seq) })
    }.map(Records::parse)

    private fun sessionCall(operation: String, done: (Boolean) -> Unit = {}, fields: JsonObjectBuilder.() -> Unit = {}) {
        val id = state.value.sessionId ?: return done(false)
        call(operation, buildJsonObject { put("id", id); fields() }, done)
    }

    /** [done] learns whether the daemon took the request, so a caller can keep what the user typed. */
    private fun call(operation: String, payload: JsonObject, done: (Boolean) -> Unit = {}) {
        scope.launch {
            runCatching { connection.call(operation, payload) }
                .onSuccess { done(true) }
                .onFailure {
                    report(it)
                    done(false)
                }
        }
    }

    private fun report(failure: Throwable) {
        mutableMessages.trySend(failureText(failure))
    }

    private fun idPayload(id: String) = buildJsonObject { put("id", id) }

    companion object {
        /** Raw bytes per chunk: about 700 KB once base64-encoded, far below a link frame. */

        fun parseProviders(reply: JsonObject): List<ProviderInfo> =
            (reply["providers"] as? JsonArray).orEmpty().mapNotNull { element ->
                val value = element as? JsonObject ?: return@mapNotNull null
                ProviderInfo(
                    name = value.text("name") ?: return@mapNotNull null,
                    protocol = value.text("protocol") ?: "openai",
                    baseUrl = value.text("base_url").orEmpty(),
                    apiKeySet = value.bool("api_key_set") ?: false,
                    models = (value["models"] as? JsonArray).orEmpty().mapNotNull { model ->
                        val spec = model as? JsonObject ?: return@mapNotNull null
                        ModelSpec(
                            name = spec.text("name") ?: return@mapNotNull null,
                            vision = spec.bool("vision") ?: false,
                            thinking = spec.text("thinking") ?: "none",
                            contextWindow = spec.long("context_window") ?: 0,
                            maxOutput = spec.long("max_output") ?: 0,
                            thinkingEnabled = spec.bool("thinking_enabled") ?: true,
                        )
                    },
                )
            }

        fun parseAgents(reply: JsonObject): List<AgentInfo> =
            (reply["agents"] as? JsonArray).orEmpty().mapNotNull { element ->
                val value = element as? JsonObject ?: return@mapNotNull null
                AgentInfo(
                    name = value.text("name") ?: return@mapNotNull null,
                    description = value.text("description").orEmpty(),
                    model = value.text("model"),
                    builtin = value.bool("builtin") ?: false,
                )
            }

        fun parseSessions(reply: JsonObject): List<SessionSummary> =
            (reply["sessions"] as? JsonArray).orEmpty().mapNotNull { element ->
                val value = element as? JsonObject ?: return@mapNotNull null
                SessionSummary(
                    id = value.text("id") ?: return@mapNotNull null,
                    title = value.text("title").orEmpty(),
                    agent = value.text("agent") ?: ChatState.DEFAULT_AGENT,
                    model = value.text("model"),
                    updatedMs = value.long("updated_ms") ?: 0,
                    state = value.text("state") ?: "idle",
                    automated = value.text("source") == "automation",
                    readSeq = value.long("read_seq"),
                )
            }

        /** Splits automation sessions from user conversations for the drawer folder (ui.md §3). */
        fun partitionSessions(sessions: List<SessionSummary>): Pair<List<SessionSummary>, List<SessionSummary>> =
            sessions.partition { it.automated }

        /** Highest-priority status among a group of sessions: waiting > failed > running/queued > completed (D17). */
        fun highestStatusLight(sessions: List<SessionSummary>): String? {
            var bestRank = 0
            var bestState: String? = null
            for (session in sessions) {
                val rank = when (session.state) {
                    "waiting" -> 4
                    "failed" -> 3
                    "running", "queued" -> 2
                    "completed" -> 1
                    else -> 0
                }
                if (rank > bestRank) {
                    bestRank = rank
                    bestState = session.state
                }
            }
            return bestState
        }
    }
}
