package com.harnessgeek.ui.product.maintenance

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.jsonObject

enum class MaintenanceBlocker { None, StoreCorrupt }

/** One validated S-UI-017 `getMaintenanceState` reply. */
data class MaintenanceState(val blocker: MaintenanceBlocker, val cleanupVerified: Boolean) {
    /** MaintenanceRecovery is the bootstrap root exactly while a blocker exists. */
    val recoveryRequired: Boolean get() = blocker != MaintenanceBlocker.None

    /** A reset action is offered only for a blocker whose live-resource cleanup is verified. */
    val resetAvailable: Boolean get() = recoveryRequired && cleanupVerified
}

object MaintenanceReplies {
    fun state(reply: String): MaintenanceState? = runCatching {
        val value = Json.parseToJsonElement(reply).jsonObject
        require("error" !in value && value.version())
        MaintenanceState(
            blocker = when (value.string("blocker")) {
                "none" -> MaintenanceBlocker.None
                "store_corrupt" -> MaintenanceBlocker.StoreCorrupt
                else -> error("blocker")
            },
            cleanupVerified = when (value.string("cleanup")) {
                "verified" -> true
                "unverified" -> false
                else -> error("cleanup")
            },
        )
    }.getOrNull()

    /** True for the S-UI-017 `{schema_version:1,reset:true}` success reply (forward-compatible with extra fields). */
    fun resetSucceeded(reply: String): Boolean = runCatching {
        val value = Json.parseToJsonElement(reply).jsonObject
        "error" !in value && value.version() &&
            (value.getValue("reset") as JsonPrimitive).let { !it.isString && it.booleanOrNull == true }
    }.getOrDefault(false)

    /** Extracts a daemon error code if a reply failed, or null. */
    fun errorCode(reply: String): String? = runCatching {
        val value = Json.parseToJsonElement(reply).jsonObject
        (value["error"] as? JsonPrimitive)?.takeIf { it.isString }?.content
    }.getOrNull()

    private fun JsonObject.version(): Boolean =
        (get("schema_version") as? JsonPrimitive)?.let { !it.isString && it.content == "1" } == true

    private fun JsonObject.string(name: String): String =
        (getValue(name) as JsonPrimitive).also { require(it.isString) }.content
}
