package com.harnessgeek.app

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ChatWebBridgeTest {
    @Test
    fun routesOnlyChatAssetsAndSessionImages() {
        assertEquals(
            ChatWebRoute.Asset("index.html"),
            routeChatUrl("https", "appassets.androidplatform.net", "/chat/"),
        )
        assertEquals(
            ChatWebRoute.Asset("assets/katex.woff2"),
            routeChatUrl("https", "appassets.androidplatform.net", "/chat/assets/katex.woff2"),
        )
        assertEquals(
            ChatWebRoute.Blocked,
            routeChatUrl("https", "appassets.androidplatform.net", "/chat/../secret"),
        )
        assertEquals(
            ChatWebRoute.Blocked,
            routeChatUrl("https", "appassets.androidplatform.net", "/third-party-direct.tsv"),
        )
        assertEquals(
            ChatWebRoute.Blocked,
            routeChatUrl("https", "example.com", "/chat/index.html"),
        )
        assertEquals(
            ChatWebRoute.Blocked,
            routeChatUrl("http", "appassets.androidplatform.net", "/chat/index.html"),
        )
        assertEquals(
            ChatWebRoute.SessionImage("sess-1", 42L, 0),
            routeChatUrl("https", "appassets.androidplatform.net", "/session-image/sess-1/42/0"),
        )
        assertEquals(
            ChatWebRoute.Blocked,
            routeChatUrl("https", "appassets.androidplatform.net", "/session-image/sess-1/0/0"),
        )
        assertEquals(
            ChatWebRoute.Blocked,
            routeChatUrl("https", "appassets.androidplatform.net", "/session-image/../42/0"),
        )
    }

    @Test
    fun detectsImageMimeTypes() {
        assertEquals("image/png", detectImageMimeType(byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 1, 2, 3, 4)))
        assertEquals("image/jpeg", detectImageMimeType(byteArrayOf(0xFF.toByte(), 0xD8.toByte(), 0xFF.toByte())))
        assertEquals("image/gif", detectImageMimeType("GIF89a".encodeToByteArray()))
        assertEquals("application/octet-stream", detectImageMimeType(byteArrayOf(1, 2, 3)))
    }

    @Test
    fun parsesPageMessagesSafely() {
        assertEquals(WebPageAction.Ready, parseWebPageAction("""{"type":"ready"}"""))
        assertEquals(
            WebPageAction.LoadOlder(7, 100L),
            parseWebPageAction("""{"type":"load_older","generation":7,"before_seq":100}"""),
        )
        assertEquals(
            WebPageAction.TaskControl(3, "t-1", "cancel"),
            parseWebPageAction("""{"type":"task","generation":3,"task_id":"t-1","op":"cancel"}"""),
        )
        assertNull(parseWebPageAction("""{"type":"unknown"}"""))
        assertNull(parseWebPageAction("not-json"))
    }

    @Test
    fun buildsBridgeMessagesWithExpectedFields() {
        val record = buildJsonObject {
            put("seq", 1)
            put("at_ms", 1000)
            put("body", buildJsonObject {
                put("kind", "user")
                put("text", "hi")
                put("source", "user")
            })
        }
        val sessionMsg = WebBridgeMessages.session(
            generation = 5,
            sessionId = "s-5",
            state = "running",
            records = listOf(record),
            hasOlder = true,
        )
        assertEquals("session", sessionMsg["type"]?.jsonPrimitive?.content)
        assertEquals(5, sessionMsg["generation"]?.jsonPrimitive?.int)
        assertEquals("s-5", sessionMsg["session_id"]?.jsonPrimitive?.content)
        assertEquals("running", sessionMsg["state"]?.jsonPrimitive?.content)
        assertEquals(true, sessionMsg["has_older"]?.jsonPrimitive?.content?.toBoolean())
        assertEquals(1, sessionMsg["records"]?.jsonArray?.size)

        val deltaMsg = WebBridgeMessages.streamDelta(5, 2L, "text", "hello", null)
        assertEquals("stream", deltaMsg["type"]?.jsonPrimitive?.content)
        assertTrue(deltaMsg["event"]?.jsonObject?.get("text")?.jsonPrimitive?.content == "hello")

        val pendingMsg = WebBridgeMessages.streamPending(
            5,
            listOf(PendingMessage(1L, "wait", listOf("a.png"), 1L, true)),
            sending = true,
        )
        assertEquals(
            JsonArray(listOf(JsonPrimitive("a.png"))),
            pendingMsg["event"]?.jsonObject?.get("items")?.jsonArray?.get(0)?.jsonObject?.get("attachments"),
        )
    }
}
