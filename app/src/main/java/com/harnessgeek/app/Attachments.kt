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

/**
 * A file the user picked for the next message, not read yet: one the system picker shared
 * ([uri]), uploaded when sent, or one on the phone named by its full [path], sent as that path.
 */
data class PendingAttachment(val uri: Uri?, val name: String, val image: Boolean, val path: String? = null)

/** An attachment ready to upload: its file name, bytes, and whether it goes as an image. */
class PreparedAttachment(val name: String, val bytes: ByteArray, val image: Boolean)

/**
 * Reads picked files for upload (architecture.md §6): an image is scaled so its long edge is at
 * most [IMAGE_EDGE] pixels and re-encoded as PNG or JPEG; any other file goes as it is.
 */
class AttachmentReader(private val resolver: ContentResolver) : AttachmentSource {
    override fun describe(uri: Uri, image: Boolean): PendingAttachment {
        val queried = runCatching {
            resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst()) cursor.getString(0) else null
            }
        }.getOrNull()
        val name = queried?.trim()?.ifEmpty { null }
            ?: uri.lastPathSegment?.substringAfterLast('/')?.trim()?.ifEmpty { null }
            ?: "file"
        return PendingAttachment(uri, name, image)
    }

    override suspend fun read(attachment: PendingAttachment): PreparedAttachment = withContext(Dispatchers.IO) {
        val uri = attachment.uri ?: throw IOException("${attachment.name}: not a shared file")
        val type = resolver.getType(uri).orEmpty()
        val prepared = if (attachment.image && type != "image/gif") image(attachment, type) else raw(attachment)
        if (prepared.bytes.size > LIMIT_BYTES) throw IOException("${attachment.name}: larger than 20 MB")
        prepared
    }

    private fun raw(attachment: PendingAttachment): PreparedAttachment {
        val bytes = resolver.openInputStream(checkNotNull(attachment.uri))?.use { input ->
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
        val bitmap = decodeScaledBitmap(ImageDecoder.createSource(resolver, checkNotNull(attachment.uri)), IMAGE_EDGE)
        try {
            val png = type == "image/png" || bitmap.hasAlpha()
            val output = ByteArrayOutputStream()
            val encoded = bitmap.compress(if (png) Bitmap.CompressFormat.PNG else Bitmap.CompressFormat.JPEG, JPEG_QUALITY, output)
            if (!encoded) throw IOException("${attachment.name}: failed to encode image")
            val base = attachment.name.substringBeforeLast('.')
            return PreparedAttachment("$base.${if (png) "png" else "jpg"}", output.toByteArray(), image = true)
        } finally {
            bitmap.recycle()
        }
    }

    companion object {
        const val IMAGE_EDGE = 1568
        const val LIMIT_BYTES = 20 * 1024 * 1024
        private const val BUFFER_BYTES = 64 * 1024
        private const val JPEG_QUALITY = 90
    }
}

internal fun decodeScaledBitmap(source: ImageDecoder.Source, maxEdge: Int): Bitmap =
    ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
        val edge = maxOf(info.size.width, info.size.height)
        if (edge > maxEdge) {
            val scale = maxEdge.toFloat() / edge
            decoder.setTargetSize(
                (info.size.width * scale).toInt().coerceAtLeast(1),
                (info.size.height * scale).toInt().coerceAtLeast(1),
            )
        }
        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
    }

private val uploadPrefix = Regex("^(att|img)-[0-9a-f]{8}-")

internal fun isImageAttachment(name: String): Boolean =
    uploadPrefix.find(name)?.groupValues?.get(1) == "img"

/**
 * An attachment as the user knows it: a file on the phone by its full path, an upload by the name
 * the user gave it, without the daemon's `att-`/`img-xxxxxxxx-` prefix.
 */
fun attachmentLabel(name: String): String =
    if (name.startsWith("/")) name else uploadPrefix.replace(name.substringAfterLast('/'), "")
