package com.harnessgeek.ui

import com.harnessgeek.ui.product.about.ProductInfo
import com.harnessgeek.ui.product.diagnostics.DiagnosticsExport
import com.harnessgeek.ui.product.maintenance.MaintenanceBlocker
import com.harnessgeek.ui.product.maintenance.MaintenanceReplies
import java.io.File
import java.time.Instant
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class I11_ProductDataTest {
    @Test
    fun diagnosticsExportsTheAvailableSnapshotWithoutFaultFiles() {
        val now = Instant.parse("2026-09-15T08:09:10.123456Z")
        for (live in listOf(null, "not json", """{"schema_version":2,"session":{"started":false}}""")) {
            val export = Json.parseToJsonElement(
                DiagnosticsExport.build(now, buildJsonObject { put("apk_version_name", "0.1.0") }, live, buildJsonObject { }),
            ).jsonObject
            assertEquals("unavailable", export.getValue("live_status").jsonPrimitive.content)
            assertFalse(export.containsKey("live_snapshot"))
            assertFalse(export.containsKey("fault_files"))
            assertEquals("2026-09-15T08:09:10.123Z", export.getValue("generated_at").jsonPrimitive.content)
        }
        val available = Json.parseToJsonElement(
            DiagnosticsExport.build(now, buildJsonObject { }, """{"schema_version":1,"status":{"version":1001}}""", buildJsonObject { }),
        ).jsonObject
        assertEquals("available", available.getValue("live_status").jsonPrimitive.content)
        assertTrue(available.getValue("live_snapshot").jsonObject.containsKey("status"))
        // A Runtime that did not start still exports its reason and the daemon's log.
        val failed = Json.parseToJsonElement(
            DiagnosticsExport.build(
                now,
                buildJsonObject { },
                """{"schema_version":1,"start_failure":{"code":"IO_ERROR"},"log":"boom"}""",
                buildJsonObject { },
            ),
        ).jsonObject
        assertEquals("boom", failed.getValue("live_snapshot").jsonObject.getValue("log").jsonPrimitive.content)
        assertEquals("harnessgeek-diagnostics-20260915-080910.json", DiagnosticsExport.fileName(now))
    }

    @Test
    fun I11_G05_licensesAndMaintenanceRepliesComeFromTheirOwners() {
        val inventory = File("../tools/third-party-direct.tsv").readText()
        val entries = ProductInfo.licenses(inventory)
        assertTrue(entries.isNotEmpty())
        assertTrue(entries.none { it.name.contains("WinFlexBison") })
        assertEquals(entries.sortedWith(compareBy(String.CASE_INSENSITIVE_ORDER) { it.name }), entries)
        assertEquals("1.10.6 | BSD-3-Clause", entries.single { it.name == "libpcap" }.supportingText)
        assertNull(ProductInfo.repositoryUrl("UNCONFIGURED", "harnessgeek"))
        assertEquals("https://github.com/o/r", ProductInfo.repositoryUrl("o", "r"))

        val state = requireNotNull(MaintenanceReplies.state("""{"schema_version":1,"blocker":"store_corrupt","cleanup":"verified"}"""))
        assertEquals(MaintenanceBlocker.StoreCorrupt, state.blocker)
        assertTrue(state.recoveryRequired && state.resetAvailable)
        assertFalse(requireNotNull(MaintenanceReplies.state("""{"schema_version":1,"blocker":"store_corrupt","cleanup":"unverified"}""")).resetAvailable)
        assertNull(MaintenanceReplies.state("""{"schema_version":1,"error":"IO_ERROR"}"""))
        assertTrue(MaintenanceReplies.resetSucceeded("""{"schema_version":1,"reset":true}"""))
        assertFalse(MaintenanceReplies.resetSucceeded("""{"schema_version":1,"error":"HOST_TRANSITION_PENDING"}"""))
    }
}
