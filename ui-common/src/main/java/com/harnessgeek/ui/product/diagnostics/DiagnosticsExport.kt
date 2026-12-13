package com.harnessgeek.ui.product.diagnostics

import java.time.Instant
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import java.time.temporal.ChronoUnit
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put

object DiagnosticsExport {
    const val EXPORT_LIMIT_BYTES = 1_048_576
    private val millis = DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'").withZone(ZoneOffset.UTC)
    private val fileStamp = DateTimeFormatter.ofPattern("yyyyMMdd-HHmmss").withZone(ZoneOffset.UTC)

    fun fileName(now: Instant): String = "harnessgeek-diagnostics-${fileStamp.format(now)}.json"

    /**
     * Builds the export; the daemon's snapshot is included whenever it answered in its schema, also
     * when the Runtime did not start and the snapshot holds only the reason and the log.
     */
    fun build(
        generatedAt: Instant,
        productVersions: JsonObject,
        liveSnapshotReply: String?,
        releaseIdentifiers: JsonObject,
    ): String {
        val liveSnapshot = liveSnapshotReply?.let { reply ->
            runCatching { Json.parseToJsonElement(reply).jsonObject }.getOrNull()
        }?.takeIf { snapshot ->
            (snapshot["schema_version"] as? JsonPrimitive)?.let { !it.isString && it.content == "1" } == true
        }
        val encoded = buildJsonObject {
            put("schema_version", 1)
            put("generated_at", millis.format(generatedAt.truncatedTo(ChronoUnit.MILLIS)))
            put("product_versions", productVersions)
            put("live_status", if (liveSnapshot != null) "available" else "unavailable")
            liveSnapshot?.let { put("live_snapshot", it) }
            // The UpdateManager maintenance ring is owned by I12 and has no entries before it exists.
            put("maintenance_ring", buildJsonArray { })
            put("release_identifiers", releaseIdentifiers)
        }.toString()
        check(encoded.encodeToByteArray().size <= EXPORT_LIMIT_BYTES) { "diagnostic export exceeds its bound" }
        return encoded
    }
}
