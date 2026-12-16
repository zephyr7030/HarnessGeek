package com.harnessgeek.ui.diagnostics

import android.content.ContentResolver
import android.net.Uri
import android.provider.DocumentsContract
import com.harnessgeek.ui.client.RuntimeConnection
import com.harnessgeek.ui.product.diagnostics.DiagnosticsExport
import java.time.Instant
import kotlinx.coroutines.CancellationException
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
    suspend fun liveSnapshot(): String? = withTimeoutOrNull(LIVE_DEADLINE_MILLIS) {
        try {
            client.diagnosticsSnapshot()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            null
        }
    }

    fun fileName(): String = DiagnosticsExport.fileName(Instant.now())

    /** Builds a fresh export and writes it to the user-selected document; cleans up 0-byte files on failure. */
    suspend fun writeResult(uri: Uri, resolver: ContentResolver): Result<Unit> {
        val encoded = try {
            DiagnosticsExport.build(Instant.now(), productVersions, liveSnapshot(), releaseIdentifiers)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            cleanupEmptyDocument(uri, resolver)
            return Result.failure(failure)
        }
        return withContext(Dispatchers.IO) {
            try {
                checkNotNull(resolver.openOutputStream(uri, "wt")).use { it.write(encoded.encodeToByteArray()) }
                Result.success(Unit)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                cleanupEmptyDocument(uri, resolver)
                Result.failure(failure)
            }
        }
    }

    /** Backwards-compatible boolean wrapper. */
    suspend fun write(uri: Uri, resolver: ContentResolver): Boolean = writeResult(uri, resolver).isSuccess

    private fun cleanupEmptyDocument(uri: Uri, resolver: ContentResolver) {
        runCatching { DocumentsContract.deleteDocument(resolver, uri) }
    }

    private companion object {
        /** The Service bounds its own read to 2000 ms; this covers the Binder round trip. */
        const val LIVE_DEADLINE_MILLIS = 2_500L
    }
}

internal const val JSON_MIME = "application/json"
