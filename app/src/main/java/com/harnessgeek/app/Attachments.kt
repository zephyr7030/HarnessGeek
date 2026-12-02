package com.harnessgeek.app

import android.content.ContentResolver
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import android.provider.OpenableColumns
import java.io.ByteArrayOutputStream
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** A file the user picked for the next message, not read yet. */
data class PendingAttachment(val uri: Uri, val name: String, val image: Boolean)

/** An attachment ready to upload: its file name, bytes, and whether it goes as an image. */
class PreparedAttachment(val name: String, val bytes: ByteArray, val image: Boolean)

/**
 * Reads picked files for upload (architecture.md §6): an image is scaled so its long edge is at
 * most [IMAGE_EDGE] pixels and re-encoded as PNG or JPEG; any other file goes as it is.
 */
class AttachmentReader(private val resolver: ContentResolver) {
    fun describe(uri: Uri, image: Boolean): PendingAttachment {
        val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) cursor.getString(0) else null
        } ?: uri.lastPathSegment?.substringAfterLast('/') ?: "file"
        return PendingAttachment(uri, name, image)
    }

    suspend fun read(attachment: PendingAttachment): PreparedAttachment = withContext(Dispatchers.IO) {
        val type = resolver.getType(attachment.uri).orEmpty()
        val prepared = if (attachment.image && type != "image/gif") image(attachment, type) else raw(attachment)
        if (prepared.bytes.size > LIMIT_BYTES) throw IOException("${attachment.name}: larger than 20 MB")
        prepared
    }

    private fun raw(attachment: PendingAttachment): PreparedAttachment {
        val bytes = resolver.openInputStream(attachment.uri)?.use { input ->
            val output = ByteArrayOutputStream()
            val buffer = ByteArray(BUFFER_BYTES)
            while (true) {
                val read = input.read(buffer)
                if (read < 0) break
                output.write(buffer, 0, read)
                if (output.size() > LIMIT_BYTES) throw IOException("${attachment.name}: larger than 20 MB")
            }
            output.toByteArray()
        } ?: throw IOException("${attachment.name}: cannot be read")
        return PreparedAttachment(attachment.name, bytes, attachment.image)
    }

    private fun image(attachment: PendingAttachment, type: String): PreparedAttachment {
        val bitmap = ImageDecoder.decodeBitmap(ImageDecoder.createSource(resolver, attachment.uri)) { decoder, info, _ ->
            val edge = maxOf(info.size.width, info.size.height)
            if (edge > IMAGE_EDGE) {
                val scale = IMAGE_EDGE.toFloat() / edge
                decoder.setTargetSize((info.size.width * scale).toInt().coerceAtLeast(1), (info.size.height * scale).toInt().coerceAtLeast(1))
            }
            // A software bitmap can be compressed.
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        }
        val png = type == "image/png"
        val output = ByteArrayOutputStream()
        bitmap.compress(if (png) Bitmap.CompressFormat.PNG else Bitmap.CompressFormat.JPEG, JPEG_QUALITY, output)
        bitmap.recycle()
        val base = attachment.name.substringBeforeLast('.')
        return PreparedAttachment("$base.${if (png) "png" else "jpg"}", output.toByteArray(), image = true)
    }

    companion object {
        const val IMAGE_EDGE = 1568
        const val LIMIT_BYTES = 20 * 1024 * 1024
        private const val BUFFER_BYTES = 64 * 1024
        private const val JPEG_QUALITY = 90
    }
}

/** An uploaded attachment's name as the user gave it, without the daemon's `att-`/`img-xxxxxxxx-` prefix. */
fun attachmentLabel(name: String): String = Regex("^(att|img)-[0-9a-f]{8}-").replace(name.substringAfterLast('/'), "")
