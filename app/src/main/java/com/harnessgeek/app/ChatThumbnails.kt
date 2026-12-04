package com.harnessgeek.app

import android.graphics.ImageDecoder
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.produceState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.io.IOException
import java.nio.ByteBuffer
import java.util.Base64
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

internal data class ChatImageOwner(val sessionId: String, val view: Int, val revision: Long)

internal sealed interface Thumbnail {
    data object Loading : Thumbnail
    data object Cleared : Thumbnail
    data class Unavailable(val reason: String? = null) : Thumbnail
    data class Ready(val image: ImageBitmap) : Thumbnail
}

private const val THUMBNAIL_EDGE_PX = 384
private const val THUMBNAIL_TIMEOUT_MILLIS = 15_000L

internal sealed interface SessionImageBytes {
    data class Ready(val bytes: ByteArray) : SessionImageBytes
    data object NotFound : SessionImageBytes
    data class Unavailable(val reason: String? = null) : SessionImageBytes
}

internal class ChatThumbnailReader(private val connection: DaemonConnection) {
    // Several images can enter composition together when a folded group opens.
    private val slots = Semaphore(2)

    suspend fun readRaw(sessionId: String, seq: Long, index: Int): SessionImageBytes = withContext(Dispatchers.IO) {
        slots.withPermit {
            withTimeoutOrNull(THUMBNAIL_TIMEOUT_MILLIS) {
                try {
                    SessionImageBytes.Ready(read(sessionId, seq, index))
                } catch (error: LinkRefusal) {
                    if (error.code == "NOT_FOUND") SessionImageBytes.NotFound else SessionImageBytes.Unavailable(error.reason)
                } catch (error: IOException) {
                    SessionImageBytes.Unavailable(error.localizedMessage)
                } catch (error: IllegalArgumentException) {
                    SessionImageBytes.Unavailable(error.localizedMessage)
                }
            } ?: SessionImageBytes.Unavailable()
        }
    }

    suspend fun load(owner: ChatImageOwner, seq: Long, index: Int): Thumbnail = withContext(Dispatchers.IO) {
        when (val result = readRaw(owner.sessionId, seq, index)) {
            is SessionImageBytes.Ready -> try {
                val bitmap = ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(result.bytes))) { decoder, info, _ ->
                    val size = info.size
                    val edge = maxOf(size.width, size.height)
                    if (edge > THUMBNAIL_EDGE_PX) {
                        val scale = THUMBNAIL_EDGE_PX.toFloat() / edge
                        decoder.setTargetSize(
                            (size.width * scale).toInt().coerceAtLeast(1),
                            (size.height * scale).toInt().coerceAtLeast(1),
                        )
                    }
                    decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                }
                Thumbnail.Ready(bitmap.asImageBitmap())
            } catch (error: IOException) {
                Thumbnail.Unavailable(error.localizedMessage)
            } catch (error: IllegalArgumentException) {
                Thumbnail.Unavailable(error.localizedMessage)
            }
            SessionImageBytes.NotFound -> Thumbnail.Cleared
            is SessionImageBytes.Unavailable -> Thumbnail.Unavailable(result.reason)
        }
    }

    private suspend fun read(sessionId: String, seq: Long, index: Int): ByteArray {
        var bytes: ByteArray? = null
        var offset = 0
        while (true) {
            val reply = connection.call("session.image", buildJsonObject {
                put("id", sessionId)
                put("seq", seq)
                put("index", index)
                put("offset", offset)
            })
            val total = reply.text("total_bytes")?.toIntOrNull()
                ?.takeIf { it in 1..AttachmentReader.LIMIT_BYTES }
                ?: throw IOException("Invalid image size")
            val destination = bytes ?: ByteArray(total).also { bytes = it }
            val chunk = Base64.getDecoder().decode(reply.text("data") ?: throw IOException("Missing image data"))
            if (total != destination.size || chunk.isEmpty() || chunk.size > total - offset) {
                throw IOException("Invalid image chunk")
            }
            chunk.copyInto(destination, offset)
            offset += chunk.size
            if (offset == total) return destination
        }
    }
}

@Composable
internal fun ChatThumbnail(
    reader: ChatThumbnailReader,
    owner: ChatImageOwner,
    seq: Long,
    index: Int,
    description: String,
    screenshot: Boolean,
) {
    key(owner, seq, index) {
        val thumbnail by produceState<Thumbnail>(Thumbnail.Loading, reader) {
            value = reader.load(owner, seq, index)
        }
        Box(
            Modifier.width(112.dp).height(96.dp).clip(RoundedCornerShape(8.dp))
                .background(MaterialTheme.colorScheme.surfaceContainerHigh),
            contentAlignment = Alignment.Center,
        ) {
            when (val result = thumbnail) {
                is Thumbnail.Ready -> Image(
                    result.image, description, Modifier.matchParentSize(), contentScale = ContentScale.Fit,
                )
                else -> {
                    val label = when (result) {
                        Thumbnail.Loading -> R.string.chat_image_loading
                        Thumbnail.Cleared -> if (screenshot) R.string.chat_screenshot_cleared else R.string.chat_attachment_cleared
                        else -> R.string.chat_image_unavailable
                    }
                    Text(
                        (result as? Thumbnail.Unavailable)?.reason?.takeIf { it.isNotBlank() } ?: stringResource(label),
                        Modifier.padding(8.dp),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.labelSmall,
                        textAlign = TextAlign.Center,
                        maxLines = 4,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}
