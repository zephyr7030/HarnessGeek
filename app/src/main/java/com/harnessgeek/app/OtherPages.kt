package com.harnessgeek.app

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import com.harnessgeek.ui.product.runtime.PublicResult

private val AddedLine = Color(0x332E7D32)
private val RemovedLine = Color(0x33C62828)

@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun SimplePage(title: String, back: () -> Unit, content: @Composable () -> Unit) {
    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(title) },
                navigationIcon = { IconButton(onClick = back) { Icon(Icons.AutoMirrored.Outlined.ArrowBack, stringResource(R.string.action_back)) } },
            )
        },
    ) { padding -> Column(Modifier.fillMaxSize().padding(padding)) { content() } }
}

/** One tool call's file changes, each file with its path and coloured lines (ui.md §5). */
@Composable
fun DiffPage(viewModel: ChatViewModel, seqs: List<Long>, back: () -> Unit) {
    var diffs by remember { mutableStateOf<List<RecordBody.Diff>?>(null) }
    var failure by remember { mutableStateOf<String?>(null) }
    var attempt by remember { mutableIntStateOf(0) }
    LaunchedEffect(seqs, attempt) {
        diffs = null
        failure = null
        val read = seqs.map { viewModel.record(it) }
        val error = read.firstNotNullOfOrNull { it.exceptionOrNull() }
        if (error != null) failure = failureText(error) else diffs = read.mapNotNull { it.getOrNull()?.body as? RecordBody.Diff }
    }
    SimplePage(stringResource(R.string.diff_title), back) {
        failure?.let { reason ->
            Text(reason, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(start = 24.dp, top = 24.dp, end = 24.dp))
            TextButton(onClick = { attempt++ }, modifier = Modifier.padding(horizontal = 12.dp)) { Text(stringResource(R.string.chat_retry)) }
            return@SimplePage
        }
        val loaded = diffs
        if (loaded == null) {
            CircularProgressIndicator(Modifier.padding(24.dp))
            return@SimplePage
        }
        val bodies = remember(loaded) {
            loaded.map { diff -> if (diff.change.type == "text") diffBody(diff.change.diff.orEmpty()) else emptyList() }
        }
        LazyColumn(Modifier.fillMaxSize()) {
            loaded.forEachIndexed { fileIndex, diff ->
                item(key = "header:$fileIndex:${diff.path}", contentType = "header") {
                    Text(
                        diff.path,
                        style = MaterialTheme.typography.titleSmall,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceContainerHigh).padding(12.dp),
                    )
                }
                val change = diff.change
                when (change.type) {
                    "text" -> {
                        val lines = bodies[fileIndex]
                        items(lines.size, key = { lineIndex -> "line:$fileIndex:$lineIndex" }, contentType = { "line" }) { lineIndex ->
                            val line = lines[lineIndex]
                            val lineScroll = rememberScrollState()
                            Text(
                                line,
                                fontFamily = FontFamily.Monospace,
                                style = MaterialTheme.typography.bodySmall,
                                softWrap = false,
                                color = if (line.startsWith("@@")) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .background(
                                        when {
                                            line.startsWith("+") -> AddedLine
                                            line.startsWith("-") -> RemovedLine
                                            else -> Color.Transparent
                                        },
                                    )
                                    .horizontalScroll(lineScroll)
                                    .padding(horizontal = 12.dp),
                            )
                        }
                    }
                    "operation" -> item(key = "op:$fileIndex", contentType = "operation") {
                        Text(
                            listOfNotNull(change.operation, change.destination?.let { "→ $it" }).joinToString(" "),
                            modifier = Modifier.padding(12.dp),
                        )
                    }
                    else -> item(key = "none:$fileIndex", contentType = "notice") {
                        Text(
                            stringResource(R.string.diff_not_generated, change.reason.orEmpty()),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.padding(12.dp),
                        )
                    }
                }
                item(key = "div:$fileIndex", contentType = "divider") { HorizontalDivider() }
            }
        }
    }
}


/**
 * A unified diff without its file header: the header is everything before the first hunk, so a
 * changed line whose text starts with `--` or `++` stays.
 */
fun diffBody(diff: String): List<String> = diff.lines().dropWhile { !it.startsWith("@@") }
