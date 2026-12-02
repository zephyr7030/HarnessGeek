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

    data class User(val seq: Long, val text: String, val attachments: List<String>, val automated: Boolean) : ChatItem {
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

    /** Thinking and tool calls of a finished turn that produced no text between them. */
    data class Folded(val items: List<ChatItem>, val tools: Int) : ChatItem {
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
) {
    fun withRecord(record: Record): Timeline {
        if (record.seq <= lastSeq) return this
        val body = record.body
        val kept = if (body is RecordBody.Rewind) records.filter { it.seq <= body.toSeq } else records + record
        return copy(
            records = kept,
            lastSeq = record.seq,
            streaming = streaming?.takeIf { it.seq > record.seq },
            retry = null,
        )
    }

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

    /** Older records read page by page before the ones held. */
    fun withOlder(older: List<Record>): Timeline {
        val first = records.firstOrNull()?.seq ?: Long.MAX_VALUE
        return copy(records = older.filter { it.seq < first } + records)
    }

    val firstSeq: Long? get() = records.firstOrNull()?.seq

    /** The tool now running: an open call or one the model is still writing. */
    fun activeTool(): String? {
        streaming?.tools?.lastOrNull()?.let { return it }
        val closed = records.mapNotNull { (it.body as? RecordBody.ToolResult)?.callId }.toSet()
        val answered = records.mapNotNull { (it.body as? RecordBody.User)?.answersCall }.toSet()
        return records.lastOrNull { record ->
            val body = record.body
            body is RecordBody.ToolCall && body.callId !in closed && body.callId !in answered
        }?.let { (it.body as RecordBody.ToolCall).tool }
    }

    /** The call id of the question still open: asked, and neither answered nor closed. */
    fun openQuestion(): String? = items().lastOrNull { it is ChatItem.Ask && it.answer == null && !it.cancelled }
        ?.let { (it as ChatItem.Ask).callId }

    fun items(): List<ChatItem> {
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
        val items = ArrayList<ChatItem>(records.size + 2)
        for (record in records) {
            when (val body = record.body) {
                // A continuation is the runner asking the model to go on after the output limit.
                is RecordBody.User -> if (body.answersCall == null && body.source != "continuation") {
                    items += ChatItem.User(record.seq, body.text, body.attachments, body.source == "automation")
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
        val folded = fold(items.toList(), lastEnd)
        items.clear()
        items += folded
        streaming?.let { live ->
            if (live.thinking.isNotEmpty()) items += ChatItem.Thinking(live.seq, live.thinking, null, live = true)
            if (live.text.isNotEmpty()) items += ChatItem.Reply(live.seq, live.text, complete = false, live = true)
        }
        return items
    }

    companion object {
        const val ASK_USER = "ask_user"

        /**
         * Folds each run of thinking and tool rows holding two or more tool calls, in turns that
         * ended before [lastEnd]; the turn still running stays open.
         */
        fun fold(items: List<ChatItem>, lastEnd: Long?): List<ChatItem> {
            if (lastEnd == null) return items
            val folded = ArrayList<ChatItem>(items.size)
            val run = ArrayList<ChatItem>()
            fun flush() {
                val tools = run.count { it is ChatItem.Tool }
                if (tools >= 2) folded += ChatItem.Folded(run.toList(), tools) else folded += run
                run.clear()
            }
            for (item in items) {
                val seq = when (item) {
                    is ChatItem.Thinking -> item.seq
                    is ChatItem.Tool -> item.seq
                    else -> null
                }
                if (seq != null && seq < lastEnd) {
                    run += item
                } else {
                    flush()
                    folded += item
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
