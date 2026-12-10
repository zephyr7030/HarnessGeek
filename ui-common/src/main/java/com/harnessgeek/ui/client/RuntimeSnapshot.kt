package com.harnessgeek.ui.client

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long

data class RuntimeSnapshot(
    val version: Long,
    val sdkInt: Int,
    val hostGeneration: Long,
) {
    companion object {
        fun failureReason(envelope: ByteArray): String? = runCatching {
            val error = Json.parseToJsonElement(envelope.decodeToString()).jsonObject.getValue("error").jsonObject
            when (error.getValue("code").jsonPrimitive.content) {
                "IO_ERROR" -> "STORE_UNAVAILABLE"
                "PROTOCOL_INCOMPATIBLE" -> "PROTOCOL_MISMATCH"
                else -> "RUNTIME_UNAVAILABLE"
            }
        }.getOrNull()

        fun fromResponse(envelope: ByteArray): RuntimeSnapshot {
            val root = Json.parseToJsonElement(envelope.decodeToString()).jsonObject
            require(root.getValue("outcome").jsonPrimitive.content == "success")
            val result = root.getValue("result").jsonObject
            return RuntimeSnapshot(
                version = result.getValue("version").jsonPrimitive.long,
                sdkInt = result.getValue("sdk_int").jsonPrimitive.int,
                hostGeneration = result.getValue("host_generation").jsonPrimitive.long,
            )
        }
    }
}

sealed interface ClientState {
    data object Disconnected : ClientState
    data object Connecting : ClientState
    data class Available(
        val snapshot: RuntimeSnapshot,
        val refreshing: Boolean = false,
    ) : ClientState
    data class Unavailable(val reason: String) : ClientState
}

/** The client state established by one context.status reply. */
fun resolveContextRefresh(response: ByteArray?): ClientState = response?.let { envelope ->
    runCatching { RuntimeSnapshot.fromResponse(envelope) }
        .fold(
            onSuccess = { ClientState.Available(it) },
            onFailure = {
                ClientState.Unavailable(
                    RuntimeSnapshot.failureReason(envelope) ?: "PROTOCOL_MISMATCH",
                )
            },
        )
} ?: ClientState.Unavailable("RUNTIME_UNAVAILABLE")
