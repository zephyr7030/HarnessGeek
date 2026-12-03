package com.harnessgeek.app

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.longOrNull

/** One transcript record as snapshots and `record` events carry it (contract `TranscriptRecord`). */
data class Record(val seq: Long, val atMs: Long, val model: String?, val body: RecordBody)

sealed interface RecordBody {
    data class User(
        val text: String,
        val attachments: List<String>,
        val source: String,
        val answersCall: String?,
    ) : RecordBody

    data class Assistant(
        val thinking: String,
        val text: String,
        val complete: Boolean,
        val thinkingMs: Long?,
    ) : RecordBody

    data class ToolCall(val callId: String, val tool: String, val arguments: JsonElement) : RecordBody

    data class ToolResult(
        val callId: String,
        val outcome: String,
        val output: JsonElement,
        val images: List<String>,
        val truncated: Boolean,
    ) : RecordBody

    data class Diff(val callId: String, val path: String, val change: FileChange) : RecordBody

    data class Summary(val text: String) : RecordBody

    data class Rewind(val toSeq: Long) : RecordBody

    data class TurnEnd(val status: String, val error: String?, val cause: String? = null) : RecordBody

    /** A kind this App does not know: a newer daemon; it is not shown. */
    data object Unknown : RecordBody
}

/** contract `FileChange`: a text diff (its text only when read whole), no diff, or an operation. */
data class FileChange(
    val type: String,
    val added: Int = 0,
    val removed: Int = 0,
    val diff: String? = null,
    val reason: String? = null,
    val operation: String? = null,
    val destination: String? = null,
)

object Records {
    fun parse(value: JsonObject): Record? {
        val seq = value.long("seq") ?: return null
        val body = value["body"] as? JsonObject ?: return null
        return Record(seq, value.long("at_ms") ?: 0, value.text("model"), body(body))
    }

    private fun body(body: JsonObject): RecordBody = when (body.text("kind")) {
        "user" -> RecordBody.User(
            text = body.text("text").orEmpty(),
            attachments = body.strings("attachments"),
            source = body.text("source") ?: "user",
            answersCall = body.text("answers_call"),
        )
        "assistant" -> RecordBody.Assistant(
            thinking = (body["thinking"] as? JsonArray).orEmpty()
                .mapNotNull { (it as? JsonObject)?.takeIf { block -> block.text("type") == "thinking" }?.text("text") }
                .joinToString("\n\n"),
            text = body.text("text").orEmpty(),
            complete = body.bool("complete") ?: true,
            thinkingMs = body.long("thinking_ms"),
        )
        "tool_call" -> RecordBody.ToolCall(
            callId = body.text("call_id").orEmpty(),
            tool = body.text("tool").orEmpty(),
            arguments = body["arguments"] ?: JsonNull,
        )
        "tool_result" -> RecordBody.ToolResult(
            callId = body.text("call_id").orEmpty(),
            outcome = body.text("outcome") ?: "ok",
            output = body["output"] ?: JsonNull,
            images = body.strings("images"),
            truncated = body.bool("output_truncated") ?: false,
        )
        "diff" -> {
            val change = body["change"] as? JsonObject ?: JsonObject(emptyMap())
            RecordBody.Diff(
                callId = body.text("call_id").orEmpty(),
                path = body.text("path").orEmpty(),
                change = FileChange(
                    type = change.text("type") ?: "not_generated",
                    added = change.long("added")?.toInt() ?: 0,
                    removed = change.long("removed")?.toInt() ?: 0,
                    diff = change.text("diff"),
                    reason = change.text("reason"),
                    operation = change.text("operation"),
                    destination = change.text("destination"),
                ),
            )
        }
        "summary" -> RecordBody.Summary(body.text("text").orEmpty())
        "rewind" -> body.long("to_seq")?.let(RecordBody::Rewind) ?: RecordBody.Unknown
        "turn_end" -> RecordBody.TurnEnd(body.text("status") ?: "completed", body.text("error"), body.text("cause"))
        else -> RecordBody.Unknown
    }
}

/** What the conversation page shows, built from the records and the reply still streaming. */
sealed interface ChatItem {
    val key: String

    /**
     * A message of the user. [awaiting]: sent during a run, and the model has not replied since.
     * [pending]: sent from here and not recorded yet; its [seq] is the negative local id.
     */
    data class User(
        val seq: Long,
        val text: String,
        val attachments: List<String>,
        val automated: Boolean,
        val awaiting: Boolean = false,
        val pending: Boolean = false,
    ) : ChatItem {
        override val key get() = "u$seq"
    }

    data class Thinking(val seq: Long, val text: String, val millis: Long?, val live: Boolean) : ChatItem {
        override val key get() = "t$seq"
    }

    data class Reply(val seq: Long, val text: String, val complete: Boolean, val live: Boolean) : ChatItem {
        override val key get() = "r$seq"
    }

    data class Tool(
        val seq: Long,
        val callId: String,
        val tool: String,
        val arguments: JsonElement,
        val result: RecordBody.ToolResult?,
        val resultSeq: Long?,
        val diffs: List<DiffRef>,
    ) : ChatItem {
        override val key get() = "c$seq"
        val hasTextDiff = diffs.any { it.change.type == "text" }
        val added = diffs.sumOf { it.change.added }
        val removed = diffs.sumOf { it.change.removed }
    }

    data class Ask(
        val seq: Long,
        val callId: String,
        val question: String,
        val options: List<String>,
        val answer: String?,
        val cancelled: Boolean,
    ) : ChatItem {
        override val key get() = "a$seq"
    }

    data class Summary(val seq: Long, val text: String) : ChatItem {
        override val key get() = "s$seq"
    }

    /** A completed turn's process: its thinking, tool calls and the replies before its answer. */
    data class Folded(val items: List<ChatItem>) : ChatItem {
        val tools: Int get() = items.count { it is Tool }
        override val key get() = "f" + items.first().key
    }

    /** A turn that failed or was cut off; only the last one offers a retry. */
    data class Ended(val seq: Long, val status: String, val error: String?, val cause: String?, val retry: Boolean) : ChatItem {
        override val key get() = "e$seq"
    }
}

data class DiffRef(val seq: Long, val path: String, val change: FileChange)

/** A failed model request that runs again at [atMillis] (wall clock); its streamed output is dropped. */
data class RetryWait(val attempt: Int, val atMillis: Long, val cause: String?)

/**
 * A message sent from here and not recorded yet: an interjection is recorded only when the
 * running turn takes it. A user record with its text after [afterSeq] takes its place.
 */
data class PendingMessage(val id: Long, val text: String, val attachments: List<String>, val afterSeq: Long, val interjection: Boolean)

/** The model's reply as it streams, before its record exists; `seq` is the record it becomes. */
data class Streaming(val seq: Long, val thinking: String = "", val text: String = "", val tools: List<String> = emptyList())

/**
 * One session's records in seq order, with rewinds applied, plus the streaming reply. Records at
 * or below [lastSeq] are already here; a later event repeating them is dropped (architecture.md §6).
 */
data class Timeline(
    val records: List<Record> = emptyList(),
    val lastSeq: Long = 0,
    val streaming: Streaming? = null,
    val retry: RetryWait? = null,
    val pending: List<PendingMessage> = emptyList(),
    /** Each rewind seen, as the seq it went back to and its own seq: what lies between is void. */
    val rewinds: List<Pair<Long, Long>> = emptyList(),
) {
    fun withRecord(record: Record): Timeline {
        if (record.seq <= lastSeq) return this
        val body = record.body
        val kept = if (body is RecordBody.Rewind) records.filter { it.seq <= body.toSeq } else records + record
        val arrived = if (body is RecordBody.User) {
            val candidates = pending.filter { it.afterSeq < record.seq }
            if (body.answersCall == null) {
                listOfNotNull(candidates.firstOrNull { it.text == body.text })
            } else {
                var end = 0
                candidates.filter { it.interjection }.takeWhile { message ->
                    val start = if (end == 0) 0 else end + 2
                    val separatorMatches = end == 0 || body.text.startsWith("\n\n", end)
                    val matches = separatorMatches && body.text.startsWith(message.text, start)
                    if (matches) end = start + message.text.length
                    matches
                }.takeIf { end == body.text.length }.orEmpty()
            }
        } else emptyList()
        return copy(
            records = kept,
            lastSeq = record.seq,
            streaming = streaming?.takeIf { it.seq > record.seq },
            retry = null,
            pending = if (arrived.isEmpty()) pending else pending - arrived.toSet(),
            rewinds = if (body is RecordBody.Rewind) rewinds + (body.toSeq to record.seq) else rewinds,
        )
    }

    fun withPending(message: PendingMessage): Timeline = copy(pending = pending + message)

    fun withoutPending(id: Long): Timeline = copy(pending = pending.filterNot { it.id == id })

    fun withRetry(wait: RetryWait): Timeline = copy(streaming = null, retry = wait)

    fun withDelta(seq: Long, kind: String, text: String?, tool: String?): Timeline {
        if (seq <= lastSeq) return this
        val current = streaming?.takeIf { it.seq == seq } ?: Streaming(seq)
        val next = when (kind) {
            "thinking" -> current.copy(thinking = current.thinking + text.orEmpty())
            "text" -> current.copy(text = current.text + text.orEmpty())
            "tool_call" -> current.copy(tools = current.tools + tool.orEmpty())
            else -> current
        }
        return copy(streaming = next, retry = null)
    }

    /**
     * Older records read page by page before the ones held. A page asked for before a rewind
     * arrived can still hold records the rewind voided; they stay out.
     */
    fun withOlder(older: List<Record>): Timeline {
        val first = records.firstOrNull()?.seq ?: Long.MAX_VALUE
        val kept = older.filter { record ->
            record.seq < first && rewinds.none { (to, at) -> record.seq > to && record.seq < at }
        }
        return copy(records = kept + records)
    }

    val firstSeq: Long? get() = records.firstOrNull()?.seq

    /** The tool now running: an open call or one the model is still writing. */
    fun activeTool(): String? {
        streaming?.tools?.lastOrNull()?.let { return it }
        val closed = records.mapNotNull { (it.body as? RecordBody.ToolResult)?.callId }.toSet()
        val answered = records.mapNotNull { (it.body as? RecordBody.User)?.answersCall }.toSet()
        val lastEnd = records.lastOrNull { it.body is RecordBody.TurnEnd }?.seq ?: 0L
        return records.firstOrNull { record ->
            val body = record.body
            record.seq > lastEnd && body is RecordBody.ToolCall && body.callId !in closed && body.callId !in answered
        }?.let { (it.body as RecordBody.ToolCall).tool }
    }

    /** The call id of the question still open: asked, and neither answered nor closed. */
    fun openQuestion(): String? = items().lastOrNull { it is ChatItem.Ask && it.answer == null && !it.cancelled }
        ?.let { (it as ChatItem.Ask).callId }

    fun items(): List<ChatItem> = recordedItems().map(::withStreamingStatus) + transientItems()

    fun withStreamingStatus(item: ChatItem): ChatItem =
        if (item is ChatItem.User && item.awaiting && streaming?.seq?.let { it > item.seq } == true) {
            item.copy(awaiting = false)
        } else item

    fun recordedItems(): List<ChatItem> {
        val results = HashMap<String, Pair<Long, RecordBody.ToolResult>>()
        val answers = HashMap<String, String>()
        val diffs = HashMap<String, MutableList<DiffRef>>()
        for (record in records) {
            when (val body = record.body) {
                is RecordBody.ToolResult -> results[body.callId] = record.seq to body
                is RecordBody.User -> body.answersCall?.let { answers[it] = body.text }
                is RecordBody.Diff -> diffs.getOrPut(body.callId) { mutableListOf() } += DiffRef(record.seq, body.path, body.change)
                else -> Unit
            }
        }
        val lastEnd = records.lastOrNull { it.body is RecordBody.TurnEnd }?.seq
        val turnAfterEnd = lastEnd != null && records.any { it.seq > lastEnd && it.body is RecordBody.User }
        // The model replied once it wrote anything after a message, or the turn ended.
        val lastReply = records.lastOrNull { it.body is RecordBody.Assistant || it.body is RecordBody.TurnEnd }?.seq
        val items = ArrayList<ChatItem>(records.size + 2)
        for (record in records) {
            when (val body = record.body) {
                // A continuation is the runner asking the model to go on after the output limit.
                is RecordBody.User -> if (body.answersCall == null && body.source != "continuation") {
                    val awaiting = body.source == "interjection" && (lastReply == null || lastReply <= record.seq)
                    items += ChatItem.User(record.seq, body.text, body.attachments, body.source == "automation", awaiting)
                }
                is RecordBody.Assistant -> {
                    if (body.thinking.isNotBlank()) items += ChatItem.Thinking(record.seq, body.thinking, body.thinkingMs, live = false)
                    if (body.text.isNotEmpty() || !body.complete) {
                        items += ChatItem.Reply(record.seq, body.text, body.complete, live = false)
                    }
                }
                is RecordBody.ToolCall -> if (body.tool == ASK_USER) {
                    val input = body.arguments.obj("input")
                    items += ChatItem.Ask(
                        seq = record.seq,
                        callId = body.callId,
                        question = input?.text("question").orEmpty(),
                        options = input?.strings("options").orEmpty(),
                        answer = answers[body.callId],
                        cancelled = results[body.callId] != null,
                    )
                } else {
                    val result = results[body.callId]
                    items += ChatItem.Tool(
                        seq = record.seq,
                        callId = body.callId,
                        tool = body.tool,
                        arguments = body.arguments,
                        result = result?.second,
                        resultSeq = result?.first,
                        diffs = diffs[body.callId].orEmpty(),
                    )
                }
                is RecordBody.Summary -> items += ChatItem.Summary(record.seq, body.text)
                // A completed turn with an error is a reply cut at the output limit after its continuations.
                is RecordBody.TurnEnd -> if (body.status == "failed" || body.status == "interrupted" || (body.status == "completed" && body.error != null)) {
                    items += ChatItem.Ended(record.seq, body.status, body.error, body.cause, retry = body.status != "completed" && record.seq == lastEnd && !turnAfterEnd)
                }
                is RecordBody.ToolResult, is RecordBody.Diff, is RecordBody.Rewind, RecordBody.Unknown -> Unit
            }
        }
        val ends = records.mapNotNull { record ->
            (record.body as? RecordBody.TurnEnd)?.let { record.seq to (it.status == "completed") }
        }
        val activeFrom = records.lastOrNull { record ->
            val body = record.body
            body is RecordBody.User && body.source in TURN_OPENINGS
        }?.seq
        return fold(items, ends, activeFrom)
    }

    fun transientItems(): List<ChatItem> = buildList {
        streaming?.let { live ->
            if (live.thinking.isNotEmpty()) add(ChatItem.Thinking(live.seq, live.thinking, null, live = true))
            if (live.text.isNotEmpty()) add(ChatItem.Reply(live.seq, live.text, complete = false, live = true))
        }
        pending.forEach { message ->
            add(ChatItem.User(-message.id, message.text, message.attachments, automated = false, awaiting = message.interjection, pending = true))
        }
    }

    companion object {
        const val ASK_USER = "ask_user"
        private val TURN_OPENINGS = setOf("user", "automation", "session")

        /**
         * A successful piece leaves its last reply and its questions outside. An open piece
         * folds completed work and leaves its pending tool outside; live deltas are added later.
         * Interrupted and failed pieces keep their original order and stay open.
         */
        private fun fold(items: List<ChatItem>, ends: List<Pair<Long, Boolean>>, activeFrom: Long?): List<ChatItem> {
            val folded = ArrayList<ChatItem>(items.size)
            val piece = ArrayList<ChatItem>()
            var endIndex = 0

            fun flush() {
                val turn = ends.getOrNull(endIndex)
                when (turn?.second) {
                    false -> folded += piece
                    true -> {
                        val answer = piece.lastOrNull() as? ChatItem.Reply
                        val process = piece.filter { it !== answer && it !is ChatItem.Ask }
                        if (process.none { it is ChatItem.Tool || it is ChatItem.Reply }) {
                            folded += piece
                        } else {
                            folded += ChatItem.Folded(process)
                            folded += piece.filterIsInstance<ChatItem.Ask>()
                            answer?.let { folded += it }
                        }
                    }
                    null -> {
                        val finished = ArrayList<ChatItem>()
                        val outside = ArrayList<ChatItem>()
                        var pendingTool = false
                        for (step in piece) {
                            when (step) {
                                is ChatItem.Thinking -> if (step.live) outside += step else finished += step
                                is ChatItem.Reply -> if (step.complete && !step.live) finished += step else outside += step
                                is ChatItem.Tool -> if (step.result != null) {
                                    finished += step
                                } else if (!pendingTool) {
                                    outside += step
                                    pendingTool = true
                                }
                                else -> outside += step
                            }
                        }
                        if (finished.isNotEmpty()) folded += ChatItem.Folded(finished)
                        folded += outside
                    }
                }
                piece.clear()
            }

            for (item in items) {
                val seq = when (item) {
                    is ChatItem.Thinking -> item.seq
                    is ChatItem.Tool -> item.seq
                    is ChatItem.Reply -> item.seq
                    is ChatItem.Ask -> item.seq
                    else -> null
                }
                if (seq == null) {
                    flush()
                    folded += item
                    continue
                }
                while (endIndex < ends.size && ends[endIndex].first <= seq) {
                    flush()
                    endIndex++
                }
                if (endIndex == ends.size && activeFrom != null && seq < activeFrom) {
                    folded += item
                } else {
                    piece += item
                }
            }
            flush()
            return folded
        }
    }
}

/** One line for a tool call: its action and the input that tells calls apart. */
fun toolSummary(arguments: JsonElement): String {
    val action = (arguments as? JsonObject)?.text("action").orEmpty()
    val input = arguments.obj("input")
    val detail = SUMMARY_KEYS.firstNotNullOfOrNull { key -> input?.text(key) }
        // Runtime tools name their file or element as `target: {type, value}`.
        ?: input?.obj("target")?.text("value")
        ?: input?.values?.firstNotNullOfOrNull { (it as? JsonPrimitive)?.takeIf { value -> value.isString }?.content }
    val line = listOfNotNull(action.ifEmpty { null }, detail?.lineSequence()?.firstOrNull()).joinToString(" ")
    return if (line.length > SUMMARY_LIMIT) line.take(SUMMARY_LIMIT) + "…" else line
}

private val SUMMARY_KEYS = listOf("command", "path", "url", "name", "query", "package", "text", "id")
private const val SUMMARY_LIMIT = 80

internal fun JsonObject.text(key: String): String? = (this[key] as? JsonPrimitive)?.takeIf { it !is JsonNull }?.contentOrNull

internal fun JsonObject.long(key: String): Long? = (this[key] as? JsonPrimitive)?.longOrNull

internal fun JsonObject.bool(key: String): Boolean? = (this[key] as? JsonPrimitive)?.booleanOrNull

internal fun JsonObject.strings(key: String): List<String> =
    (this[key] as? JsonArray).orEmpty().mapNotNull { (it as? JsonPrimitive)?.contentOrNull }

internal fun JsonElement.obj(key: String): JsonObject? = (this as? JsonObject)?.get(key) as? JsonObject
