package com.harnessgeek.app

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ChatModelTest {
    private fun record(json: String) = Records.parse(Json.parseToJsonElement(json).jsonObject)!!

    private fun timeline(vararg json: String) = json.fold(Timeline()) { timeline, line -> timeline.withRecord(record(line)) }

    @Test
    fun empty_new_conversation_is_derived_without_discarding_its_choices() {
        val empty = ChatState(draft = Draft(agent = "editor", model = "p/ready"))
        assertTrue(empty.emptyNewChat)
        assertEquals(false, empty.copy(sending = true).emptyNewChat)
        assertEquals(false, empty.copy(sessionId = "existing").emptyNewChat)
    }

    @Test
    fun saved_models_without_limits_stay_out_of_conversation_choices() {
        val incomplete = ModelSpec("pending", false, "none", 128_000, 0)
        val ready = ModelSpec("ready", true, "none", 128_000, 8_192)
        val provider = ProviderInfo("p", "openai", "https://example.com", true, listOf(incomplete, ready))
        val chat = ChatState(providers = listOf(provider))
        assertEquals(listOf(ready), provider.availableModels)
        assertEquals("p/ready", chat.modelRef)
        assertEquals(ready, chat.model)
        assertNull(chat.copy(draft = Draft(model = "p/pending")).model)
        assertEquals(false, chat.copy(providers = listOf(provider.copy(models = listOf(incomplete)))).hasModel)
    }

    @Test
    fun a_turn_becomes_bubble_thinking_tool_row_and_reply() {
        val items = timeline(
            """{"seq":1,"at_ms":0,"body":{"kind":"user","text":"hi","source":"user"}}""",
            """{"seq":2,"at_ms":0,"model":"p/m","body":{"kind":"assistant","thinking":[{"type":"thinking","text":"hmm"}],"text":"","complete":true,"thinking_ms":1200}}""",
            """{"seq":3,"at_ms":0,"body":{"kind":"tool_call","call_id":"c1","tool":"filesystem","arguments":{"action":"write","input":{"path":"/a.sh","content":"x"}}}}""",
            """{"seq":4,"at_ms":0,"body":{"kind":"diff","call_id":"c1","path":"/a.sh","change":{"type":"text","added":6,"removed":2}}}""",
            """{"seq":5,"at_ms":0,"body":{"kind":"tool_result","call_id":"c1","outcome":"ok","output":"done"}}""",
            """{"seq":6,"at_ms":0,"body":{"kind":"assistant","text":"ok","complete":true}}""",
            """{"seq":7,"at_ms":0,"body":{"kind":"turn_end","status":"stopped"}}""",
        ).items()
        assertEquals(listOf("u1", "t2", "c3", "r6"), items.map { it.key })
        val tool = items[2] as ChatItem.Tool
        assertEquals("ok", tool.result?.outcome)
        assertEquals(6, tool.diffs.single().change.added)
        assertEquals("write /a.sh", toolSummary(tool.arguments))
        val targeted = Json.parseToJsonElement(
            """{"action":"write","input":{"content":"#!/bin/sh","mode":"create","target":{"type":"path","value":"/b.sh"}}}""",
        )
        assertEquals("write /b.sh", toolSummary(targeted))
    }

    @Test
    fun a_diff_loses_its_header_but_keeps_lines_that_look_like_one() {
        val diff = listOf("--- a.sh", "+++ a.sh", "@@ -1,2 +1,2 @@", "---flag", "+++flag", " same").joinToString("\n")
        assertEquals(listOf("@@ -1,2 +1,2 @@", "---flag", "+++flag", " same"), diffBody(diff))
    }

    @Test
    fun a_reply_cut_at_the_output_limit_says_so_without_a_retry() {
        val items = timeline(
            """{"seq":1,"at_ms":0,"body":{"kind":"user","text":"hi","source":"user"}}""",
            """{"seq":2,"at_ms":0,"body":{"kind":"assistant","text":"long","complete":true}}""",
            """{"seq":3,"at_ms":0,"body":{"kind":"turn_end","status":"completed","error":"the reply reached the maximum output length"}}""",
        ).items()
        val ended = items.last() as ChatItem.Ended
        assertEquals("completed", ended.status)
        assertEquals(false, ended.retry)
    }

    @Test
    fun deltas_stream_until_their_record_arrives_and_repeats_are_dropped() {
        var timeline = timeline("""{"seq":1,"at_ms":0,"body":{"kind":"user","text":"hi","source":"user"}}""")
        timeline = timeline.withDelta(2, "thinking", "a", null).withDelta(2, "text", "he", null).withDelta(2, "text", "llo", null)
        assertEquals(listOf("u1", "t2", "r2"), timeline.items().map { it.key })
        assertEquals("hello", (timeline.items()[2] as ChatItem.Reply).text)
        timeline = timeline.withRecord(record("""{"seq":2,"at_ms":0,"body":{"kind":"assistant","text":"hello","complete":true}}"""))
        assertNull(timeline.streaming)
        val again = timeline.withRecord(record("""{"seq":2,"at_ms":0,"body":{"kind":"assistant","text":"other","complete":true}}"""))
        assertEquals(timeline, again)
        assertEquals(timeline, timeline.withDelta(1, "text", "late", null))
    }

    @Test
    fun an_ask_shows_its_answer_and_a_rewind_voids_later_records() {
        val asked = timeline(
            """{"seq":1,"at_ms":0,"body":{"kind":"user","text":"go","source":"user"}}""",
            """{"seq":2,"at_ms":0,"body":{"kind":"tool_call","call_id":"q","tool":"ask_user","arguments":{"action":"ask","input":{"question":"Clean?","options":["Yes","No"]}}}}""",
        )
        val open = asked.items().last() as ChatItem.Ask
        assertEquals(listOf("Yes", "No"), open.options)
        assertNull(open.answer)
        assertEquals("ask_user", asked.activeTool())
        val answered = asked.withRecord(record("""{"seq":3,"at_ms":0,"body":{"kind":"user","text":"Yes","source":"answer","answers_call":"q"}}"""))
        assertEquals("Yes", (answered.items().last() as ChatItem.Ask).answer)
        assertNull(answered.activeTool())
        val rewound = answered.withRecord(record("""{"seq":4,"at_ms":0,"body":{"kind":"rewind","to_seq":1}}"""))
        assertEquals(listOf("u1"), rewound.items().map { it.key })
        assertEquals(4, rewound.lastSeq)
    }

    @Test
    fun only_the_last_failed_turn_offers_a_retry() {
        val items = timeline(
            """{"seq":1,"at_ms":0,"body":{"kind":"user","text":"a","source":"user"}}""",
            """{"seq":2,"at_ms":0,"body":{"kind":"turn_end","status":"failed","error":"401"}}""",
            """{"seq":3,"at_ms":0,"body":{"kind":"user","text":"b","source":"user"}}""",
            """{"seq":4,"at_ms":0,"body":{"kind":"turn_end","status":"interrupted"}}""",
        ).items()
        val ended = items.filterIsInstance<ChatItem.Ended>()
        assertEquals(listOf(false, true), ended.map { it.retry })
        assertEquals("401", ended.first().error)
    }

    @Test
    fun an_older_page_asked_for_before_a_rewind_does_not_bring_back_what_it_voided() {
        val user = { seq: Int, text: String -> """{"seq":$seq,"at_ms":0,"body":{"kind":"user","text":"$text","source":"user"}}""" }
        val reply = { seq: Int -> """{"seq":$seq,"at_ms":0,"body":{"kind":"assistant","text":"r$seq","complete":true}}""" }
        // The latest page: 10 and 11; the older page, asked for before the rewind, holds 5 to 9.
        var timeline = timeline(user(10, "ten"), reply(11))
        timeline = timeline.withRecord(record("""{"seq":12,"at_ms":0,"body":{"kind":"rewind","to_seq":7}}"""))
            .withRecord(record(user(13, "edited")))
        val older = listOf(user(5, "five"), reply(6), user(7, "seven"), reply(8), user(9, "nine")).map(::record)
        assertEquals(listOf("u5", "r6", "u7", "u13"), timeline.withOlder(older).items().map { it.key })
    }

    @Test
    fun an_unknown_record_kind_is_kept_out_of_sight() {
        val timeline = timeline("""{"seq":1,"at_ms":0,"body":{"kind":"future","x":1}}""")
        assertTrue(timeline.items().isEmpty())
        assertEquals(1, timeline.lastSeq)
    }

    @Test
    fun a_retry_drops_the_streamed_attempt_and_a_failure_names_its_cause() {
        var timeline = timeline("""{"seq":1,"at_ms":0,"body":{"kind":"user","text":"hi","source":"user"}}""")
        timeline = timeline.withDelta(2, "text", "par", null).withRetry(RetryWait(1, 5_000, "overloaded"))
        assertNull(timeline.streaming)
        assertEquals("overloaded", timeline.retry?.cause)
        timeline = timeline.withDelta(2, "text", "whole", null)
        assertNull(timeline.retry)
        timeline = timeline.withRecord(record("""{"seq":2,"at_ms":0,"body":{"kind":"assistant","text":"cut","complete":true}}"""))
            .withRecord(record("""{"seq":3,"at_ms":0,"body":{"kind":"user","text":"go on","source":"continuation"}}"""))
            .withRecord(record("""{"seq":4,"at_ms":0,"body":{"kind":"turn_end","status":"failed","error":"model API returned 401: no","cause":"auth"}}"""))
        assertEquals(listOf("u1", "r2", "e4"), timeline.items().map { it.key })
        val ended = timeline.items().last() as ChatItem.Ended
        assertEquals("auth", ended.cause)
        assertTrue(ended.retry)
    }

    @Test
    fun finished_and_running_steps_fold_but_a_stopped_turn_stays_open() {
        val call = { seq: Int, id: String ->
            """{"seq":$seq,"at_ms":0,"body":{"kind":"tool_call","call_id":"$id","tool":"command","arguments":{"action":"run","input":{"command":"ls"}}}}"""
        }
        val result = { seq: Int, id: String ->
            """{"seq":$seq,"at_ms":0,"body":{"kind":"tool_result","call_id":"$id","outcome":"ok","output":"x"}}"""
        }
        val finished = timeline(
            """{"seq":1,"at_ms":0,"body":{"kind":"user","text":"go","source":"user"}}""",
            """{"seq":2,"at_ms":0,"body":{"kind":"assistant","thinking":[{"type":"thinking","text":"hm"}],"text":"","complete":true}}""",
            call(3, "a"), result(4, "a"), call(5, "b"), result(6, "b"),
            """{"seq":7,"at_ms":0,"body":{"kind":"assistant","text":"done","complete":true}}""",
            """{"seq":8,"at_ms":0,"body":{"kind":"turn_end","status":"completed"}}""",
        )
        val items = finished.items()
        assertEquals(listOf("u1", "ft2", "r7"), items.map { it.key })
        assertEquals(2, (items[1] as ChatItem.Folded).tools)
        val running = finished
            .withRecord(record("""{"seq":9,"at_ms":0,"body":{"kind":"user","text":"again","source":"user"}}"""))
            .withRecord(record(call(10, "c")))
            .withRecord(record(result(11, "c")))
            .withRecord(record(call(12, "d")))
        assertEquals(listOf("u1", "ft2", "r7", "u9", "fc10", "c12"), running.items().map { it.key })
        val stopped = running
            .withRecord(record(result(13, "d")))
            .withRecord(record("""{"seq":14,"at_ms":0,"body":{"kind":"turn_end","status":"interrupted"}}"""))
        assertEquals(listOf("u1", "ft2", "r7", "u9", "c10", "c12", "e14"), stopped.items().map { it.key })
    }

    @Test
    fun an_active_turn_folds_three_finished_tools_and_leaves_the_current_step_out() {
        val user = """{"seq":1,"at_ms":0,"body":{"kind":"user","text":"go","source":"user"}}"""
        fun call(seq: Int, id: Int) = """{"seq":$seq,"at_ms":0,"body":{"kind":"tool_call","call_id":"$id","tool":"command","arguments":{}}}"""
        fun result(seq: Int, id: Int) = """{"seq":$seq,"at_ms":0,"body":{"kind":"tool_result","call_id":"$id","outcome":"ok","output":"x"}}"""
        val running = timeline(user, call(2, 1), result(3, 1), call(4, 2), result(5, 2), call(6, 3), result(7, 3), call(8, 4))
        assertEquals(listOf("u1", "fc2", "c8"), running.items().map { it.key })
        assertEquals(3, (running.items()[1] as ChatItem.Folded).tools)
        val streamed = running.withRecord(record(result(9, 4))).withDelta(10, "text", "answer", null)
        assertEquals(listOf("u1", "fc2", "r10"), streamed.items().map { it.key })
        val interjected = running.withRecord(record(result(9, 4)))
            .withRecord(record("""{"seq":10,"at_ms":0,"body":{"kind":"user","text":"also","source":"interjection"}}"""))
            .withRecord(record(call(11, 5)))
            .withRecord(record(result(12, 5)))
        assertEquals(listOf("u1", "fc2", "u10", "fc11"), interjected.items().map { it.key })
        val failed = interjected.withRecord(record("""{"seq":13,"at_ms":0,"body":{"kind":"turn_end","status":"failed"}}"""))
        assertEquals(listOf("u1", "c2", "c4", "c6", "c8", "u10", "c11", "e13"), failed.items().map { it.key })
    }

    @Test
    fun a_completed_turn_keeps_its_answer_and_questions_out_and_an_interjection_splits_it() {
        val items = timeline(
            """{"seq":1,"at_ms":0,"body":{"kind":"user","text":"go","source":"user"}}""",
            """{"seq":2,"at_ms":0,"body":{"kind":"assistant","text":"looking","complete":true}}""",
            """{"seq":3,"at_ms":0,"body":{"kind":"tool_call","call_id":"a","tool":"command","arguments":{}}}""",
            """{"seq":4,"at_ms":0,"body":{"kind":"tool_result","call_id":"a","outcome":"ok","output":"x"}}""",
            """{"seq":5,"at_ms":0,"body":{"kind":"tool_call","call_id":"q","tool":"ask_user","arguments":{"action":"ask","input":{"question":"Which?"}}}}""",
            """{"seq":6,"at_ms":0,"body":{"kind":"user","text":"A","source":"answer","answers_call":"q"}}""",
            """{"seq":7,"at_ms":0,"body":{"kind":"assistant","text":"half","complete":true}}""",
            """{"seq":8,"at_ms":0,"body":{"kind":"user","text":"also B","source":"interjection"}}""",
            """{"seq":9,"at_ms":0,"body":{"kind":"tool_call","call_id":"b","tool":"command","arguments":{}}}""",
            """{"seq":10,"at_ms":0,"body":{"kind":"tool_result","call_id":"b","outcome":"ok","output":"x"}}""",
            """{"seq":11,"at_ms":0,"body":{"kind":"assistant","text":"done","complete":true}}""",
            """{"seq":12,"at_ms":0,"body":{"kind":"turn_end","status":"completed"}}""",
        ).items()
        assertEquals(listOf("u1", "fr2", "a5", "r7", "u8", "fc9", "r11"), items.map { it.key })
        val first = items[1] as ChatItem.Folded
        assertEquals(listOf("r2", "c3"), first.items.map { it.key })
        assertEquals(false, (items[4] as ChatItem.User).awaiting)
    }

    @Test
    fun interjections_combined_into_an_answer_clear_both_pending_bubbles() {
        val waiting = timeline(
            """{"seq":1,"at_ms":0,"body":{"kind":"user","text":"go","source":"user"}}""",
            """{"seq":2,"at_ms":0,"body":{"kind":"tool_call","call_id":"q","tool":"ask_user","arguments":{"action":"ask","input":{"question":"Which?"}}}}""",
        ).withPending(PendingMessage(1, "first", emptyList(), 1, true))
            .withPending(PendingMessage(2, "second", emptyList(), 1, true))
        val answered = waiting.withRecord(record(
            """{"seq":3,"at_ms":0,"body":{"kind":"user","text":"first\n\nsecond","source":"answer","answers_call":"q"}}""",
        ))
        assertTrue(answered.pending.isEmpty())
        assertEquals("first\n\nsecond", answered.items().filterIsInstance<ChatItem.Ask>().single().answer)
    }

    @Test
    fun a_message_sent_during_a_run_awaits_a_reply_until_the_model_writes_again() {
        var timeline = timeline("""{"seq":1,"at_ms":0,"body":{"kind":"user","text":"go","source":"user"}}""")
            .withPending(PendingMessage(id = 1, text = "also B", attachments = emptyList(), afterSeq = 1, interjection = true))
        val sent = timeline.items().last() as ChatItem.User
        assertTrue(sent.pending && sent.awaiting)
        // The run takes it: the record replaces the pending one and still awaits a reply.
        timeline = timeline.withRecord(record("""{"seq":2,"at_ms":0,"body":{"kind":"user","text":"also B","source":"interjection"}}"""))
        assertEquals(listOf("u1", "u2"), timeline.items().map { it.key })
        assertTrue((timeline.items().last() as ChatItem.User).awaiting)
        timeline = timeline.withDelta(3, "text", "ok", null)
        assertEquals(false, (timeline.items()[1] as ChatItem.User).awaiting)
    }
}
