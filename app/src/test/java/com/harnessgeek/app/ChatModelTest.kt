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
        assertEquals(false, empty.copy(sendingKey = empty.conversationKey).emptyNewChat)
        assertTrue(empty.copy(sendingKey = empty.conversationKey, conversationKey = empty.conversationKey + 1).emptyNewChat)
        assertEquals(false, empty.copy(sessionId = "existing").emptyNewChat)
    }

    @Test
    fun recent_models_come_from_the_latest_conversations_once_more_than_five_are_offered() {
        fun spec(name: String) = ModelSpec(name, false, "none", 128_000, 8_192)
        val five = ProviderInfo("p", "openai", "https://example.com", true, (1..5).map { spec("m$it") })
        fun session(id: String, model: String?, updated: Long, agent: String = "geek", automated: Boolean = false) =
            SessionSummary(id, id, agent, model, updated, "idle", automated)
        val chat = ChatState(
            providers = listOf(five),
            agents = listOf(AgentInfo("writer", "", "p/m4", false)),
            defaultModel = "p/m5",
            sessions = listOf(
                session("a", "p/m1", 10),
                session("b", "p/m2", 40),
                session("c", "p/m1", 30),
                session("d", "p/gone", 50),
                session("e", "p/m3", 60, automated = true),
                session("f", null, 20, agent = "writer"),
                session("g", null, 5),
            ),
        )
        assertEquals(emptyList<String>(), chat.recentModels)
        val six = chat.copy(providers = listOf(five.copy(models = five.models + spec("m6"))))
        assertEquals(listOf("p/m2", "p/m1", "p/m4"), six.recentModels)
    }

    @Test
    fun the_file_picker_works_out_the_folder_above_from_its_own_path() {
        assertEquals("/storage/emulated", parentOf("/storage/emulated/0"))
        assertEquals("/", parentOf("/sdcard"))
        assertEquals("/storage", parentOf("/storage/emulated/"))
        assertNull(parentOf("/"))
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
        assertEquals(null, chat.noModelReason)
        assertEquals(NoModelReason.LimitsMissing, chat.copy(providers = listOf(provider.copy(models = listOf(incomplete)))).noModelReason)
        assertEquals(NoModelReason.NoProvider, ChatState().noModelReason)
        assertEquals(NoModelReason.NoModels, chat.copy(providers = listOf(provider.copy(models = emptyList()))).noModelReason)
    }

    @Test
    fun duplicate_or_stale_records_are_dropped() {
        var timeline = timeline("""{"seq":1,"at_ms":0,"body":{"kind":"user","text":"hi","source":"user"}}""")
        timeline = timeline.withRecord(record("""{"seq":2,"at_ms":0,"body":{"kind":"assistant","text":"hello","complete":true}}"""))
        assertEquals(2L, timeline.lastSeq)
        val again = timeline.withRecord(record("""{"seq":2,"at_ms":0,"body":{"kind":"assistant","text":"other","complete":true}}"""))
        assertEquals(timeline, again)
        assertEquals(timeline, timeline.withRecord(record("""{"seq":1,"at_ms":0,"body":{"kind":"user","text":"late","source":"user"}}""")))
    }

    @Test
    fun open_question_tracks_answer_and_rewind_voids_later_records() {
        val asked = timeline(
            """{"seq":1,"at_ms":0,"body":{"kind":"user","text":"go","source":"user"}}""",
            """{"seq":2,"at_ms":0,"body":{"kind":"tool_call","call_id":"q","tool":"ask_user","arguments":{"action":"ask","input":{"question":"Clean?","options":["Yes","No"]}}}}""",
        )
        assertEquals("q", asked.openQuestion())
        val answered = asked.withRecord(record("""{"seq":3,"at_ms":0,"body":{"kind":"user","text":"Yes","source":"answer","answers_call":"q"}}"""))
        assertNull(answered.openQuestion())
        val rewound = answered.withRecord(record("""{"seq":4,"at_ms":0,"body":{"kind":"rewind","to_seq":1}}"""))
        assertEquals(listOf(1L), rewound.records.map { it.seq })
        assertEquals(4, rewound.lastSeq)
    }

    @Test
    fun an_older_page_asked_for_before_a_rewind_does_not_bring_back_what_it_voided() {
        val user = { seq: Int, text: String -> """{"seq":$seq,"at_ms":0,"body":{"kind":"user","text":"$text","source":"user"}}""" }
        val reply = { seq: Int -> """{"seq":$seq,"at_ms":0,"body":{"kind":"assistant","text":"r$seq","complete":true}}""" }
        var timeline = timeline(user(10, "ten"), reply(11))
        timeline = timeline.withRecord(record("""{"seq":12,"at_ms":0,"body":{"kind":"rewind","to_seq":7}}"""))
            .withRecord(record(user(13, "edited")))
        val older = listOf(user(5, "five"), reply(6), user(7, "seven"), reply(8), user(9, "nine")).map(::record)
        assertEquals(listOf(5L, 6L, 7L, 13L), timeline.withOlder(older).records.map { it.seq })
    }

    @Test
    fun an_unknown_record_kind_is_kept_out_of_sight() {
        val timeline = timeline("""{"seq":1,"at_ms":0,"body":{"kind":"future","x":1}}""")
        assertEquals(listOf(RecordBody.Unknown), timeline.records.map { it.body })
        assertEquals(1, timeline.lastSeq)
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

        val blankFirstWaiting = timeline(
            """{"seq":1,"at_ms":0,"body":{"kind":"user","text":"go","source":"user"}}""",
            """{"seq":2,"at_ms":0,"body":{"kind":"tool_call","call_id":"q","tool":"ask_user","arguments":{"action":"ask","input":{"question":"Which?"}}}}""",
        ).withPending(PendingMessage(1, "", listOf("a.png"), 1, true))
            .withPending(PendingMessage(2, "follow-up", emptyList(), 1, true))
        val blankFirstAnswered = blankFirstWaiting.withRecord(record(
            """{"seq":3,"at_ms":0,"body":{"kind":"user","text":"\n\nfollow-up","attachments":["a.png"],"source":"answer","answers_call":"q"}}""",
        ))
        assertTrue(blankFirstAnswered.pending.isEmpty())
    }

    @Test
    fun providers_and_agents_parse_per_model_thinking_and_ignore_agent_thinking() {
        val providers = ChatViewModel.parseProviders(
            Json.parseToJsonElement(
                """{"providers":[{"name":"ds","protocol":"openai","base_url":"https://api.deepseek.com","api_key_set":true,"models":[{"name":"chat","vision":false,"thinking":"none","context_window":64000,"max_output":8000},{"name":"reasoner","vision":false,"thinking":"thinking_type","thinking_enabled":false,"context_window":128000,"max_output":16000}]}]}""",
            ).jsonObject,
        )
        assertEquals(listOf(true, false), providers.single().models.map { it.thinkingEnabled })

        val agents = ChatViewModel.parseAgents(
            Json.parseToJsonElement(
                """{"agents":[{"name":"geek","description":"Default","model":null,"thinking":false,"builtin":true}]}""",
            ).jsonObject,
        )
        assertEquals(listOf("geek"), agents.map { it.name })
    }

    @Test
    fun sessions_parse_five_status_lights_and_read_seq() {
        val sessions = ChatViewModel.parseSessions(
            Json.parseToJsonElement(
                """{"sessions":[
                    {"id":"s1","title":"Run","agent":"geek","updated_ms":5,"state":"running","source":"user","read_seq":2},
                    {"id":"s2","title":"Wait","agent":"geek","updated_ms":4,"state":"waiting","source":"user","read_seq":1},
                    {"id":"s3","title":"Fail","agent":"geek","updated_ms":3,"state":"failed","source":"automation","read_seq":0},
                    {"id":"s4","title":"Done","agent":"geek","updated_ms":2,"state":"completed","source":"automation","read_seq":0},
                    {"id":"s5","title":"Idle","agent":"geek","updated_ms":1,"state":"idle","source":"user"}
                ]}""",
            ).jsonObject,
        )
        assertEquals(
            listOf("running", "waiting", "failed", "completed", "idle"),
            sessions.map { it.state },
        )
        assertEquals(listOf(2L, 1L, 0L, 0L, null), sessions.map { it.readSeq })
        assertEquals(listOf(false, false, true, true, false), sessions.map { it.automated })

        val (automated, manual) = ChatViewModel.partitionSessions(sessions)
        assertEquals(listOf("s3", "s4"), automated.map { it.id })
        assertEquals(listOf("s1", "s2", "s5"), manual.map { it.id })
        assertEquals("waiting", ChatViewModel.highestStatusLight(sessions))
        assertEquals("failed", ChatViewModel.highestStatusLight(listOf(sessions[2], sessions[0], sessions[3])))
        assertEquals("running", ChatViewModel.highestStatusLight(listOf(sessions[0], sessions[3])))
        assertEquals("completed", ChatViewModel.highestStatusLight(listOf(sessions[3], sessions[4])))
        assertNull(ChatViewModel.highestStatusLight(listOf(sessions[4])))
    }

    @Test
    fun provider_url_analysis_recognizes_vendors_and_strips_endpoint_paths() {
        val oai = analyzeProviderUrl("https://api.openai.com/v1/chat/completions/")
        assertEquals("https://api.openai.com/v1", oai.normalizedUrl)
        assertEquals("openai", oai.detectedProtocol)
        assertEquals("OpenAI", oai.recognizedVendor)

        val ant = analyzeProviderUrl("https://api.anthropic.com/v1/messages")
        assertEquals("https://api.anthropic.com", ant.normalizedUrl)
        assertEquals("anthropic", ant.detectedProtocol)
        assertEquals("Anthropic", ant.recognizedVendor)

        val gem = analyzeProviderUrl("https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:generateContent")
        assertEquals("https://generativelanguage.googleapis.com/v1beta", gem.normalizedUrl)
        assertEquals("gemini", gem.detectedProtocol)
        assertEquals("Gemini", gem.recognizedVendor)

        val gemOpenAi = analyzeProviderUrl("https://generativelanguage.googleapis.com/v1beta/openai/chat/completions")
        assertEquals("https://generativelanguage.googleapis.com/v1beta/openai", gemOpenAi.normalizedUrl)
        assertEquals("openai", gemOpenAi.detectedProtocol)
        assertEquals("Gemini", gemOpenAi.recognizedVendor)
        assertEquals("Groq", analyzeProviderUrl("https://api.groq.com/openai/v1").recognizedVendor)
        assertEquals("Mistral", analyzeProviderUrl("https://api.mistral.ai/v1/chat/completions").recognizedVendor)
        assertEquals("xAI", analyzeProviderUrl("https://api.x.ai/v1").recognizedVendor)

        val custom = analyzeProviderUrl("https://proxy.example.com/custom/chat/completions", "openai")
        assertEquals("https://proxy.example.com/custom", custom.normalizedUrl)
        assertNull(custom.detectedProtocol)

        val dsAnthropic = analyzeProviderUrl("https://api.deepseek.com/anthropic/v1/messages")
        assertEquals("https://api.deepseek.com/anthropic", dsAnthropic.normalizedUrl)
        assertEquals("anthropic", dsAnthropic.detectedProtocol)
        assertEquals("DeepSeek", dsAnthropic.recognizedVendor)

        val zenAnthropic = analyzeProviderUrl("https://opencode.ai/inference/anthropic/v1/messages")
        assertEquals("https://opencode.ai/inference/anthropic", zenAnthropic.normalizedUrl)
        assertEquals("anthropic", zenAnthropic.detectedProtocol)
        assertEquals("OpenCode Zen", zenAnthropic.recognizedVendor)
    }
}
