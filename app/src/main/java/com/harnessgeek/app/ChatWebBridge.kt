package com.harnessgeek.app

import android.graphics.Bitmap
import android.graphics.ImageDecoder
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.util.Base64
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.floatOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put

private const val SESSION_IMAGE_TIMEOUT_MILLIS = 15_000L
private const val THUMBNAIL_MAX_EDGE = 512

internal sealed interface SessionImageBytes {
    data class Ready(val bytes: ByteArray) : SessionImageBytes
    data object NotFound : SessionImageBytes
    data class Unavailable(val reason: String? = null) : SessionImageBytes
}

internal class SessionImageReader(private val connection: ChatBackend) {
    private val slots = Semaphore(4)

    suspend fun readThumbnail(sessionId: String, seq: Long, index: Int): SessionImageBytes = withContext(Dispatchers.IO) {
        withTimeoutOrNull(SESSION_IMAGE_TIMEOUT_MILLIS) {
            slots.withPermit {
                try {
                    SessionImageBytes.Ready(thumbnail(read(sessionId, seq, index)))
                } catch (error: LinkRefusal) {
                    if (error.code == "NOT_FOUND") SessionImageBytes.NotFound else SessionImageBytes.Unavailable(error.reason)
                } catch (error: IOException) {
                    SessionImageBytes.Unavailable(error.localizedMessage)
                } catch (error: IllegalArgumentException) {
                    SessionImageBytes.Unavailable(error.localizedMessage)
                }
            }
        } ?: SessionImageBytes.Unavailable()
    }

    private fun thumbnail(bytes: ByteArray): ByteArray {
        val source = ImageDecoder.createSource(ByteBuffer.wrap(bytes))
        val bitmap = decodeScaledBitmap(source, THUMBNAIL_MAX_EDGE)
        try {
            val output = ByteArrayOutputStream()
            if (!bitmap.compress(Bitmap.CompressFormat.PNG, 100, output)) {
                throw IOException("Cannot encode the session thumbnail")
            }
            return output.toByteArray()
        } finally {
            bitmap.recycle()
        }
    }

    private suspend fun read(sessionId: String, seq: Long, index: Int): ByteArray {
        var bytes: ByteArray? = null
        var offset = 0
        while (true) {
            val reply = connection.call("session.image", buildJsonObject {
                put("id", sessionId)
                put("seq", seq)
                put("index", index)
                put("offset", offset)
            })
            val total = reply.text("total_bytes")?.toIntOrNull()
                ?.takeIf { it in 1..AttachmentReader.LIMIT_BYTES }
                ?: throw IOException("Invalid image size")
            val destination = bytes ?: ByteArray(total).also { bytes = it }
            val chunk = Base64.getDecoder().decode(reply.text("data") ?: throw IOException("Missing image data"))
            if (total != destination.size || chunk.isEmpty() || chunk.size > total - offset) {
                throw IOException("Invalid image chunk")
            }
            chunk.copyInto(destination, offset)
            offset += chunk.size
            if (offset == total) return destination
        }
    }
}

internal const val CHAT_WEB_HOST = "appassets.androidplatform.net"
internal const val CHAT_WEB_ORIGIN = "https://$CHAT_WEB_HOST"
internal const val CHAT_WEB_ENTRY_URL = "$CHAT_WEB_ORIGIN/chat/index.html"
internal const val CHAT_WEB_BRIDGE_NAME = "harnessgeekBridge"

internal sealed interface ChatWebRoute {
    data class Asset(val relativePath: String) : ChatWebRoute
    data class SessionImage(val sessionId: String, val seq: Long, val index: Int) : ChatWebRoute
    data object Blocked : ChatWebRoute
}

/**
 * Classifies WebView resource requests strictly to the offline `/chat/` bundle and
 * `/session-image/<session_id>/<seq>/<index>` endpoint (docs/architecture.md §6.1).
 */
internal fun routeChatUrl(scheme: String?, host: String?, path: String?): ChatWebRoute {
    if (scheme != "https" || host != CHAT_WEB_HOST || path == null) return ChatWebRoute.Blocked
    if (path == "/chat" || path == "/chat/") return ChatWebRoute.Asset("index.html")
    if (path.startsWith("/chat/")) {
        val relative = path.removePrefix("/chat/").trimStart('/')
        if (relative.isEmpty()) return ChatWebRoute.Asset("index.html")
        val segments = relative.split('/')
        if (segments.any { it.isEmpty() || it == "." || it == ".." }) return ChatWebRoute.Blocked
        return ChatWebRoute.Asset(relative)
    }
    if (path.startsWith("/session-image/")) {
        val parts = path.removePrefix("/session-image/").split('/')
        if (parts.size != 3) return ChatWebRoute.Blocked
        val sessionId = parts[0]
        if (sessionId.isEmpty() || sessionId == "." || sessionId == "..") return ChatWebRoute.Blocked
        val seq = parts[1].toLongOrNull()?.takeIf { it > 0 } ?: return ChatWebRoute.Blocked
        val index = parts[2].toIntOrNull()?.takeIf { it >= 0 } ?: return ChatWebRoute.Blocked
        return ChatWebRoute.SessionImage(sessionId, seq, index)
    }
    return ChatWebRoute.Blocked
}

internal fun detectImageMimeType(bytes: ByteArray): String {
    if (bytes.size >= 8 &&
        bytes[0] == 0x89.toByte() &&
        bytes[1] == 0x50.toByte() &&
        bytes[2] == 0x4E.toByte() &&
        bytes[3] == 0x47.toByte()
    ) return "image/png"
    if (bytes.size >= 3 &&
        bytes[0] == 0xFF.toByte() &&
        bytes[1] == 0xD8.toByte() &&
        bytes[2] == 0xFF.toByte()
    ) return "image/jpeg"
    if (bytes.size >= 12 &&
        bytes[0] == 0x52.toByte() &&
        bytes[1] == 0x49.toByte() &&
        bytes[2] == 0x46.toByte() &&
        bytes[3] == 0x46.toByte() &&
        bytes[8] == 0x57.toByte() &&
        bytes[9] == 0x45.toByte() &&
        bytes[10] == 0x42.toByte() &&
        bytes[11] == 0x50.toByte()
    ) return "image/webp"
    if (bytes.size >= 6 &&
        bytes[0] == 0x47.toByte() &&
        bytes[1] == 0x49.toByte() &&
        bytes[2] == 0x46.toByte() &&
        bytes[3] == 0x38.toByte()
    ) return "image/gif"
    return "application/octet-stream"
}

internal fun resolveDiffSeqs(records: List<Record>, targetSeq: Long): List<Long> {
    val hit = records.firstOrNull { it.seq == targetSeq } ?: return listOf(targetSeq)
    val callId = when (val body = hit.body) {
        is RecordBody.Diff -> body.callId
        is RecordBody.ToolCall -> body.callId
        else -> return listOf(targetSeq)
    }
    val matches = records.filter { (it.body as? RecordBody.Diff)?.callId == callId }.map { it.seq }
    return matches.ifEmpty { listOf(targetSeq) }
}

internal sealed interface WebPageAction {
    data object Ready : WebPageAction
    data class LoadOlder(val generation: Int, val beforeSeq: Long) : WebPageAction
    data class ExpandTool(val generation: Int, val seq: Long) : WebPageAction
    data class TaskControl(val generation: Int, val taskId: String, val op: String) : WebPageAction
    data class Edit(val generation: Int, val seq: Long, val text: String) : WebPageAction
    data class Regenerate(val generation: Int, val seq: Long) : WebPageAction
    data class Export(val generation: Int, val seq: Long) : WebPageAction
    data class Answer(val generation: Int, val callId: String, val option: String) : WebPageAction
    data class AnswerOther(val generation: Int, val callId: String) : WebPageAction
    data class Retry(val generation: Int) : WebPageAction
    data class Copy(val text: String) : WebPageAction
    data class OpenLink(val url: String) : WebPageAction
    data class OpenDiff(val generation: Int, val seq: Long) : WebPageAction
    data class OpenSummary(val generation: Int, val seq: Long) : WebPageAction
    data class NavigationSwipe(val generation: Int, val swipe: ChatSwipe) : WebPageAction
}

internal fun parseWebPageAction(rawJson: String): WebPageAction? {
    val obj = runCatching { Json.parseToJsonElement(rawJson).jsonObject }.getOrNull() ?: return null
    val type = obj.text("type") ?: return null
    val gen = (obj["generation"] as? JsonPrimitive)?.intOrNull ?: 0
    return when (type) {
        "ready" -> WebPageAction.Ready
        "load_older" -> obj["before_seq"]?.jsonPrimitive?.longOrNull?.let { WebPageAction.LoadOlder(gen, it) }
        "expand_tool" -> obj["seq"]?.jsonPrimitive?.longOrNull?.let { WebPageAction.ExpandTool(gen, it) }
        "task" -> {
            val taskId = obj.text("task_id") ?: return null
            val op = obj.text("op") ?: return null
            WebPageAction.TaskControl(gen, taskId, op)
        }
        "edit" -> {
            val seq = obj["seq"]?.jsonPrimitive?.longOrNull ?: return null
            val text = obj.text("text") ?: return null
            WebPageAction.Edit(gen, seq, text)
        }
        "regenerate" -> obj["seq"]?.jsonPrimitive?.longOrNull?.let { WebPageAction.Regenerate(gen, it) }
        "export" -> obj["seq"]?.jsonPrimitive?.longOrNull?.let { WebPageAction.Export(gen, it) }
        "answer" -> {
            val callId = obj.text("call_id") ?: return null
            val option = obj.text("option") ?: return null
            WebPageAction.Answer(gen, callId, option)
        }
        "answer_other" -> obj.text("call_id")?.let { WebPageAction.AnswerOther(gen, it) }
        "retry" -> WebPageAction.Retry(gen)
        "copy" -> obj.text("text")?.let { WebPageAction.Copy(it) }
        "open_link" -> obj.text("url")?.let { WebPageAction.OpenLink(it) }
        "open_diff" -> obj["seq"]?.jsonPrimitive?.longOrNull?.let { WebPageAction.OpenDiff(gen, it) }
        "open_summary" -> obj["seq"]?.jsonPrimitive?.longOrNull?.let { WebPageAction.OpenSummary(gen, it) }
        "navigation_swipe" -> {
            val generation = (obj["generation"] as? JsonPrimitive)?.intOrNull ?: return null
            val direction = when (obj.text("direction")) {
                "left" -> ChatSwipeDirection.Left
                "right" -> ChatSwipeDirection.Right
                else -> return null
            }
            val phase = when (obj.text("phase")) {
                "drag" -> ChatSwipePhase.Drag
                "release" -> ChatSwipePhase.Release
                "cancel" -> ChatSwipePhase.Cancel
                else -> return null
            }
            val distance = (obj["distance_px"] as? JsonPrimitive)?.floatOrNull
                ?.takeIf { it.isFinite() && it >= 0f } ?: return null
            val velocity = (obj["velocity_px_s"] as? JsonPrimitive)?.floatOrNull?.takeIf { it.isFinite() } ?: 0f
            WebPageAction.NavigationSwipe(generation, ChatSwipe(direction, phase, distance, velocity))
        }
        else -> null
    }
}

internal object WebBridgeMessages {
    fun style(
        dark: Boolean,
        reducedMotion: Boolean,
        colors: Map<String, String>,
        locale: String,
        touchSlopPx: Float,
        strings: JsonObject,
    ): JsonObject = buildJsonObject {
        put("type", "style")
        put("dark", dark)
        put("reduced_motion", reducedMotion)
        put("colors", buildJsonObject { colors.forEach { (key, hex) -> put(key, hex) } })
        put("locale", locale)
        put("touch_slop_px", touchSlopPx)
        put("strings", strings)
    }

    fun insets(topPx: Float, bottomPx: Float): JsonObject = buildJsonObject {
        put("type", "insets")
        put("top_px", topPx)
        put("bottom_px", bottomPx)
    }

    fun session(
        generation: Int,
        sessionId: String?,
        state: String,
        records: List<JsonObject>,
        hasOlder: Boolean,
    ): JsonObject = buildJsonObject {
        put("type", "session")
        put("generation", generation)
        put("session_id", sessionId)
        put("state", state)
        put("records", JsonArray(records))
        put("has_older", hasOlder)
    }

    fun records(generation: Int, records: List<JsonObject>): JsonObject = buildJsonObject {
        put("type", "records")
        put("generation", generation)
        put("records", JsonArray(records))
    }

    fun older(generation: Int, records: List<JsonObject>, hasOlder: Boolean): JsonObject = buildJsonObject {
        put("type", "older")
        put("generation", generation)
        put("records", JsonArray(records))
        put("has_older", hasOlder)
    }

    fun streamDelta(generation: Int, seq: Long, kind: String, text: String?, tool: String?): JsonObject = buildJsonObject {
        put("type", "stream")
        put("generation", generation)
        put("event", buildJsonObject {
            put("kind", kind)
            put("seq", seq)
            text?.let { put("text", it) }
            tool?.let { put("tool", it) }
        })
    }

    fun streamRetry(generation: Int, attempt: Int, delayMs: Long, cause: String?, message: String?): JsonObject = buildJsonObject {
        put("type", "stream")
        put("generation", generation)
        put("event", buildJsonObject {
            put("kind", "retry")
            put("attempt", attempt)
            put("delay_ms", delayMs)
            cause?.let { put("cause", it) }
            message?.let { put("message", it) }
        })
    }

    fun streamPending(generation: Int, pending: List<PendingMessage>, sending: Boolean): JsonObject = buildJsonObject {
        put("type", "stream")
        put("generation", generation)
        put("event", buildJsonObject {
            put("kind", "pending")
            put("sending", sending)
            put("items", JsonArray(pending.map { item ->
                buildJsonObject {
                    put("id", item.id)
                    put("text", item.text)
                    put("attachments", JsonArray(item.attachments.map(::JsonPrimitive)))
                    put("after_seq", item.afterSeq)
                    put("interjection", item.interjection)
                }
            }))
        })
    }

    fun streamState(generation: Int, state: String): JsonObject = buildJsonObject {
        put("type", "stream")
        put("generation", generation)
        put("event", buildJsonObject {
            put("kind", "session_state")
            put("state", state)
        })
    }

    fun toolResult(generation: Int, seq: Long, result: JsonObject): JsonObject = buildJsonObject {
        put("type", "tool_result")
        put("generation", generation)
        put("seq", seq)
        put("result", result)
    }

    fun taskOutput(generation: Int, taskId: String, output: JsonElement): JsonObject = buildJsonObject {
        put("type", "task_output")
        put("generation", generation)
        put("task_id", taskId)
        put("output", output)
    }

    fun scrollToBottom(generation: Int): JsonObject = buildJsonObject {
        put("type", "scroll_to_bottom")
        put("generation", generation)
    }

    fun imagesChanged(generation: Int): JsonObject = buildJsonObject {
        put("type", "images_changed")
        put("generation", generation)
    }
}
