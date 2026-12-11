package com.harnessgeek.ui.diagnostics

import android.content.ContentResolver
import android.net.Uri
import com.harnessgeek.ui.client.RuntimeConnection
import com.harnessgeek.ui.product.diagnostics.DiagnosticsExport
import java.time.Instant
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.JsonObject

/**
 * The default-process S-SEC-005 export path, shared by Diagnostics and MaintenanceRecovery. A
 * missing binding, a Service refusal or the deadline all make the live snapshot unavailable.
 */
class DiagnosticsExporter(
    private val client: RuntimeConnection,
    private val productVersions: JsonObject,
    private val releaseIdentifiers: JsonObject,
) {
    suspend fun liveSnapshot(): String? =
        withTimeoutOrNull(LIVE_DEADLINE_MILLIS) { runCatching { client.diagnosticsSnapshot() }.getOrNull() }

    fun fileName(): String = DiagnosticsExport.fileName(Instant.now())

    /** Builds a fresh export and writes it to the user-selected document; false leaves no claimed export. */
    suspend fun write(uri: Uri, resolver: ContentResolver): Boolean {
        val encoded = runCatching {
            DiagnosticsExport.build(Instant.now(), productVersions, liveSnapshot(), releaseIdentifiers)
        }.getOrNull() ?: return false
        return withContext(Dispatchers.IO) {
            runCatching {
                checkNotNull(resolver.openOutputStream(uri, "wt")).use { it.write(encoded.encodeToByteArray()) }
            }.isSuccess
        }
    }

    private companion object {
        /** The Service bounds its own read to 2000 ms; this covers the Binder round trip. */
        const val LIVE_DEADLINE_MILLIS = 2_500L
    }
}

internal const val JSON_MIME = "application/json"
