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
    fun navigationSwipesRequireGenerationAndFiniteDistance() {
        val swipe = """{"type":"navigation_swipe","generation":4,"direction":"right","phase":"drag","distance_px":12.5}"""
        assertEquals(
            WebPageAction.NavigationSwipe(4, ChatSwipe(ChatSwipeDirection.Right, ChatSwipePhase.Drag, 12.5f)),
            parseWebPageAction(swipe),
        )
        assertNull(parseWebPageAction(swipe.replace("\"generation\":4,", "")))
        assertNull(parseWebPageAction(swipe.replace("12.5", "-1")))
        assertNull(parseWebPageAction(swipe.replace("12.5", "1e99")))
        assertNull(parseWebPageAction(swipe.replace("right", "up")))
        val release = """{"type":"navigation_swipe","generation":4,"direction":"right","phase":"release","distance_px":30,"velocity_px_s":-900}"""
        assertEquals(
            WebPageAction.NavigationSwipe(4, ChatSwipe(ChatSwipeDirection.Right, ChatSwipePhase.Release, 30f, -900f)),
            parseWebPageAction(release),
        )
    }

    @Test
    fun aFlingDecidesASwipeByItsDirectionAndOtherwiseTheDistanceDoes() {
        fun released(distance: Float, velocity: Float) =
            ChatSwipe(ChatSwipeDirection.Right, ChatSwipePhase.Release, distance, velocity).completes(threshold = 100f, fling = 1000f)
        assertEquals(true, released(distance = 20f, velocity = 1500f))
        assertEquals(false, released(distance = 300f, velocity = -1500f))
        assertEquals(true, released(distance = 150f, velocity = 0f))
        assertEquals(false, released(distance = 50f, velocity = 500f))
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

    @Test
    fun parsesAllW5PageActionTypesAndResolvesDiffSeqs() {
        assertEquals(WebPageAction.Edit(2, 10L, "edited"), parseWebPageAction("""{"type":"edit","generation":2,"seq":10,"text":"edited"}"""))
        assertEquals(WebPageAction.Regenerate(2, 11L), parseWebPageAction("""{"type":"regenerate","generation":2,"seq":11}"""))
        assertEquals(WebPageAction.Export(2, 11L), parseWebPageAction("""{"type":"export","generation":2,"seq":11}"""))
        assertEquals(WebPageAction.Answer(2, "c1", "Yes"), parseWebPageAction("""{"type":"answer","generation":2,"call_id":"c1","option":"Yes"}"""))
        assertEquals(WebPageAction.AnswerOther(2, "c1"), parseWebPageAction("""{"type":"answer_other","generation":2,"call_id":"c1"}"""))
        assertEquals(WebPageAction.Retry(2), parseWebPageAction("""{"type":"retry","generation":2}"""))
        assertEquals(WebPageAction.Copy("abc"), parseWebPageAction("""{"type":"copy","text":"abc"}"""))
        assertEquals(WebPageAction.OpenLink("https://example.com"), parseWebPageAction("""{"type":"open_link","url":"https://example.com"}"""))
        assertEquals(WebPageAction.OpenDiff(2, 12L), parseWebPageAction("""{"type":"open_diff","generation":2,"seq":12}"""))
        assertEquals(WebPageAction.OpenSummary(2, 15L), parseWebPageAction("""{"type":"open_summary","generation":2,"seq":15}"""))
        assertEquals(WebPageAction.ExpandTool(2, 13L), parseWebPageAction("""{"type":"expand_tool","generation":2,"seq":13}"""))

        val records = listOf(
            Record(3L, 0L, null, RecordBody.ToolCall("c1", "filesystem", JsonPrimitive("x"))),
            Record(4L, 0L, null, RecordBody.Diff("c1", "/a.txt", FileChange("text", 1, 0))),
            Record(5L, 0L, null, RecordBody.Diff("c1", "/b.txt", FileChange("text", 2, 1))),
        )
        assertEquals(listOf(4L, 5L), resolveDiffSeqs(records, 4L))
        assertEquals(listOf(4L, 5L), resolveDiffSeqs(records, 3L))
    }
}
