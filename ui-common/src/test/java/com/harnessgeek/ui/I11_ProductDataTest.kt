package com.harnessgeek.ui

import com.harnessgeek.ui.product.runtime.PublicResult
import com.harnessgeek.ui.product.about.ProductInfo
import com.harnessgeek.ui.product.diagnostics.DiagnosticsExport
import com.harnessgeek.ui.product.diagnostics.FaultFileStatus
import com.harnessgeek.ui.product.maintenance.MaintenanceBlocker
import com.harnessgeek.ui.product.maintenance.MaintenanceReplies
import java.io.File
import java.nio.file.Files
import java.time.Instant
import java.time.ZoneId
import java.util.Locale
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonArray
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
    fun I11_G07_diagnosticsExportCarriesPriorInstanceFaultsWithoutALiveRuntime() {
        val base = Files.createTempDirectory("harnessgeek-i11-diag").toFile()
        try {
            val diagnostics = File(base, "diagnostics").apply { mkdirs() }
            File(diagnostics, "host.json").writeText(
                """{"schema_version":1,"records":[{"record_id":"99600000-0000-4000-8000-000000000001","at":"2026-09-14T08:00:00.000Z",""" +
                    """"component":"host_controller","code":"IO_ERROR","phase":"host_start","product_version":"0.1.0",""" +
                    """"boot_id":"99600000-0000-4000-8000-000000000002","runtime_instance_id":"99600000-0000-4000-8000-000000000003","repeat_count":2}]}""",
            )
            File(diagnostics, "runtime.json").writeText("""{"schema_version":1,"records":[{"record_id":"bad"}]}""")
            File(diagnostics, "maintenance.json").writeText("""{"schema_version":1,"records":[]}""")

            val files = DiagnosticsExport.readFaultFiles(base)
            assertEquals(FaultFileStatus.Ok, files.getValue("host").status)
            assertEquals(FaultFileStatus.Corrupt, files.getValue("runtime").status)
            assertEquals(FaultFileStatus.Missing, files.getValue("supervisor").status)
            assertEquals(FaultFileStatus.Ok, files.getValue("maintenance").status)

            val now = Instant.parse("2026-09-15T08:09:10.123456Z")
            for (live in listOf(null, """{"schema_version":1,"session":{"started":false,"start_failure":"IO_ERROR"}}""", "not json")) {
                val export = Json.parseToJsonElement(
                    DiagnosticsExport.build(now, buildJsonObject { put("apk_version_name", "0.1.0") }, live, files, buildJsonObject { put("application_id", "x") }),
                ).jsonObject
                assertEquals("unavailable", export.getValue("live_status").jsonPrimitive.content)
                assertFalse(export.containsKey("live_snapshot"))
                assertEquals("2026-09-15T08:09:10.123Z", export.getValue("generated_at").jsonPrimitive.content)
                val host = export.getValue("fault_files").jsonObject.getValue("host").jsonObject
                assertEquals("ok", host.getValue("status").jsonPrimitive.content)
                assertEquals("IO_ERROR", host.getValue("records").jsonArray.single().jsonObject.getValue("code").jsonPrimitive.content)
                assertFalse(export.getValue("fault_files").jsonObject.getValue("runtime").jsonObject.containsKey("records"))
            }
            val available = Json.parseToJsonElement(
                DiagnosticsExport.build(now, buildJsonObject { }, """{"schema_version":1,"session":{"started":true,"host":"magisk_backend"},"status":{"runtime":{}}}""", files, buildJsonObject { }),
            ).jsonObject
            assertEquals("available", available.getValue("live_status").jsonPrimitive.content)
            assertTrue(available.getValue("live_snapshot").jsonObject.containsKey("status"))
            assertEquals("harnessgeek-diagnostics-20260915-080910.json", DiagnosticsExport.fileName(now))
        } finally {
            base.deleteRecursively()
        }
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
        assertFalse(requireNotNull(MaintenanceReplies.state("""{"schema_version":1,"blocker":"owner_corrupt","cleanup":"unverified"}""")).resetAvailable)
        assertNull(MaintenanceReplies.state("""{"schema_version":1,"error":"IO_ERROR"}"""))
        assertTrue(MaintenanceReplies.resetSucceeded("""{"schema_version":1,"reset":true}"""))
        assertFalse(MaintenanceReplies.resetSucceeded("""{"schema_version":1,"error":"HOST_TRANSITION_PENDING"}"""))
    }
}
