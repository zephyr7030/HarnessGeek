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
                var first = true
                candidates.filter { it.interjection }.takeWhile { message ->
                    val start = if (first) 0 else end + 2
                    val separatorMatches = first || body.text.startsWith("\n\n", end)
                    val matches = separatorMatches && body.text.startsWith(message.text, start)
                    if (matches) {
                        end = start + message.text.length
                        first = false
                    }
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

    /** The call id of the question still open: asked, and neither answered nor closed. */
    fun openQuestion(): String? {
        val closed = records.mapNotNull { (it.body as? RecordBody.ToolResult)?.callId }.toSet()
        val answered = records.mapNotNull { (it.body as? RecordBody.User)?.answersCall }.toSet()
        return records.lastOrNull { record ->
            val body = record.body
            body is RecordBody.ToolCall &&
                body.tool == "ask_user" &&
                body.callId !in closed &&
                body.callId !in answered
        }?.let { (it.body as RecordBody.ToolCall).callId }
    }
}

internal fun JsonObject.text(key: String): String? = (this[key] as? JsonPrimitive)?.takeIf { it !is JsonNull }?.contentOrNull

internal fun JsonObject.long(key: String): Long? = (this[key] as? JsonPrimitive)?.longOrNull

internal fun JsonObject.bool(key: String): Boolean? = (this[key] as? JsonPrimitive)?.booleanOrNull

internal fun JsonObject.strings(key: String): List<String> =
    (this[key] as? JsonArray).orEmpty().mapNotNull { (it as? JsonPrimitive)?.contentOrNull }

internal fun JsonElement.obj(key: String): JsonObject? = (this as? JsonObject)?.get(key) as? JsonObject
