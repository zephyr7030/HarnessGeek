package com.harnessgeek.app

import android.content.res.Resources
import android.icu.text.PluralRules
import androidx.annotation.PluralsRes
import androidx.annotation.StringRes
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/**
 * The chat page's wording, by the names the page knows it under (web/chat/src/strings.ts
 * `TEXT_KEYS`). strings.xml is its only source: the App sends these in the style message.
 * Templates keep their `%1$s` placeholders, which the page fills in.
 */
internal val PAGE_TEXTS: Map<String, Int> = mapOf(
    "automation" to R.string.chat_automated,
    "awaiting" to R.string.chat_awaiting,
    "arguments" to R.string.chat_arguments,
    "result" to R.string.chat_result,
    "commandOutput" to R.string.chat_command_output,
    "screenshot" to R.string.chat_screenshot,
    "imageExpired" to R.string.chat_screenshot_cleared,
    "imageUnavailable" to R.string.chat_image_unavailable,
    "fileChanges" to R.string.chat_file_changes,
    "showAll" to R.string.chat_show_all,
    "cancelCommand" to R.string.chat_cancel_command,
    "askOther" to R.string.chat_ask_other,
    "askCancelled" to R.string.chat_ask_cancelled,
    "askChosen" to R.string.chat_ask_chosen,
    "compacted" to R.string.chat_compacted,
    "incomplete" to R.string.chat_incomplete,
    "replyCut" to R.string.chat_reply_cut,
    "interrupted" to R.string.chat_interrupted,
    "failed" to R.string.chat_failed,
    "errorDetails" to R.string.chat_error_details,
    "retry" to R.string.chat_retry,
    "thinking" to R.string.chat_thinking,
    "thought" to R.string.chat_thought,
    "thoughtFor" to R.string.chat_thought_for,
    "copy" to R.string.action_copy,
    "copied" to R.string.chat_copied,
    "editAndResend" to R.string.chat_edit_resend,
    "regenerate" to R.string.chat_regenerate,
    "exportMarkdown" to R.string.chat_export,
    "loadOlder" to R.string.chat_load_older,
    "latestMessage" to R.string.chat_to_latest,
    "renderError" to R.string.chat_web_error,
    "reload" to R.string.chat_web_reload,
    "sending" to R.string.chat_sending,
    "queued" to R.string.chat_queued,
    "runningTool" to R.string.chat_running_tool,
    "toolOk" to R.string.chat_tool_ok,
    "toolFailed" to R.string.chat_tool_failed,
    "toolCancelled" to R.string.chat_tool_cancelled,
    "toolRunning" to R.string.chat_tool_running,
    "waitingModel" to R.string.chat_waiting_model,
    "retrying" to R.string.chat_retrying,
)

/** The page's counted wording, sent as one form per plural category of the App's language. */
internal val PAGE_PLURALS: Map<String, Int> = mapOf(
    "foldedSteps" to R.plurals.chat_folded_steps,
)

/** What a failed model request's cause means to the user; [CAUSE_UNKNOWN] covers the rest. */
internal val CAUSE_TEXTS: Map<String, Int> = mapOf(
    "rate_limit" to R.string.cause_rate_limit,
    "quota" to R.string.cause_quota,
    "auth" to R.string.cause_auth,
    "content_filter" to R.string.cause_content_filter,
    "model_not_found" to R.string.cause_model_not_found,
    "context_overflow" to R.string.cause_context_overflow,
    "invalid_request" to R.string.cause_invalid_request,
    "overloaded" to R.string.cause_overloaded,
    "network" to R.string.cause_network,
    "unreachable" to R.string.cause_unreachable,
    "timeout" to R.string.cause_timeout,
    "stream" to R.string.cause_stream,
    "bad_output" to R.string.cause_bad_output,
)

@StringRes
internal val CAUSE_UNKNOWN = R.string.cause_unknown

internal fun pageStrings(resources: Resources): JsonObject = buildJsonObject {
    put("text", buildJsonObject { PAGE_TEXTS.forEach { (key, id) -> put(key, resources.getString(id)) } })
    put("plurals", buildJsonObject { PAGE_PLURALS.forEach { (key, id) -> put(key, pluralForms(resources, id)) } })
    put("causes", buildJsonObject {
        CAUSE_TEXTS.forEach { (key, id) -> put(key, resources.getString(id)) }
        put("unknown", resources.getString(CAUSE_UNKNOWN))
    })
}

/** Each plural category of the App's language with its form, picked by a whole number in it. */
private fun pluralForms(resources: Resources, @PluralsRes id: Int): JsonObject = buildJsonObject {
    val rules = PluralRules.forLocale(resources.configuration.locales[0])
    rules.keywords.forEach { keyword ->
        val sample = rules.getSamples(keyword).firstOrNull { it >= 0 && it % 1.0 == 0.0 } ?: return@forEach
        put(keyword, resources.getQuantityString(id, sample.toInt()))
    }
}
