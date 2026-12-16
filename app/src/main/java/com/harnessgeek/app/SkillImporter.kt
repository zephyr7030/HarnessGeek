package com.harnessgeek.app

import android.net.Uri
import java.io.ByteArrayInputStream
import java.io.IOException
import java.io.InputStream
import java.util.Base64
import java.util.zip.ZipInputStream
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/** Reads the document picked by the user. The daemon validates the paths and installs the skill. */
internal class SkillImporter(
    private val connection: DaemonConnection,
    private val reader: AttachmentReader,
) {
    suspend fun install(uri: Uri): String? = withContext(Dispatchers.IO) {
        val prepared = reader.read(reader.describe(uri, image = false))
        val ticket = connection.call("skills.import.begin").text("id")
            ?: throw IOException("The skill upload id is missing")
        try {
            val bytes = ByteArrayInputStream(prepared.bytes)
            val isZip = prepared.name.endsWith(".zip", ignoreCase = true) || hasZipMagic(prepared.bytes)
            if (isZip) {
                ZipInputStream(bytes).use { archive ->
                    var entry = archive.nextEntry
                    while (entry != null) {
                        if (!entry.isDirectory) {
                            normalizeArchivePath(entry.name)?.let { normalized ->
                                upload(ticket, normalized, archive)
                            }
                        }
                        archive.closeEntry()
                        entry = archive.nextEntry
                    }
                }
            } else {
                upload(ticket, "SKILL.md", bytes)
            }
            connection.call("skills.import.finish", buildJsonObject { put("id", ticket) }).text("name")
        } catch (failure: Exception) {
            withContext(NonCancellable) {
                try {
                    withTimeoutOrNull(3_000L) {
                        connection.call("skills.import.abort", buildJsonObject { put("id", ticket) })
                    }
                } catch (cleanup: IOException) {
                    failure.addSuppressed(cleanup)
                }
            }
            throw failure
        }
    }

    private fun hasZipMagic(bytes: ByteArray): Boolean =
        bytes.size >= 4 &&
            bytes[0] == 0x50.toByte() &&
            bytes[1] == 0x4B.toByte() &&
            bytes[2] == 0x03.toByte() &&
            bytes[3] == 0x04.toByte()

    private fun normalizeArchivePath(raw: String): String? {
        val clean = raw.replace('\\', '/').trimStart('/').removePrefix("./")
        val segments = clean.split('/').filter { it.isNotEmpty() && it != "." }
        if (segments.isEmpty()) return null
        if (segments.first() == "__MACOSX" || segments.last() == ".DS_Store") return null
        return segments.joinToString("/")
    }

    private suspend fun upload(ticket: String, path: String, input: InputStream) {
        val buffer = ByteArray(UPLOAD_CHUNK_BYTES)
        var offset = 0L
        while (true) {
            val read = input.read(buffer)
            if (read < 0 && offset != 0L) return
            val count = read.coerceAtLeast(0)
            val data = Base64.getEncoder().encodeToString(buffer.copyOf(count))
            val next = connection.call("skills.import.append", buildJsonObject {
                put("id", ticket)
                put("path", path)
                put("offset", offset)
                put("data", data)
            }).long("offset")
            offset += count
            if (next != offset) throw IOException("The daemon acknowledged a different skill upload offset")
            if (read < 0) return
        }
    }
}
