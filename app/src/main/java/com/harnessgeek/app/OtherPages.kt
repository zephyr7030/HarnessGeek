package com.harnessgeek.app

import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.selection.SelectionContainer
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

private val AddedLineLight = Color(0x2E2E7D32)
private val RemovedLineLight = Color(0x2EC62828)
private val AddedLineDark = Color(0x474CAF50)
private val RemovedLineDark = Color(0x47EF5350)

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
fun DiffPage(viewModel: ChatViewModel, sessionId: String, seqs: List<Long>, back: () -> Unit) {
    var diffs by remember(sessionId, seqs) { mutableStateOf<List<RecordBody.Diff>?>(null) }
    var failure by remember(sessionId, seqs) { mutableStateOf<String?>(null) }
    var attempt by remember(sessionId, seqs) { mutableIntStateOf(0) }
    val dark = isSystemInDarkTheme()
    val addedBg = if (dark) AddedLineDark else AddedLineLight
    val removedBg = if (dark) RemovedLineDark else RemovedLineLight
    LaunchedEffect(sessionId, seqs, attempt) {
        diffs = null
        failure = null
        val read = seqs.map { viewModel.record(sessionId, it) }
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
        if (loaded.isEmpty()) {
            Text(
                stringResource(R.string.diff_not_generated, ""),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(24.dp),
            )
            return@SimplePage
        }
        val bodies = remember(loaded) {
            loaded.map { diff -> if (diff.change.type == "text") diffBody(diff.change.diff.orEmpty()) else emptyList() }
        }
        SelectionContainer {
            LazyColumn(Modifier.fillMaxSize()) {
                loaded.forEachIndexed { fileIndex, diff ->
                    item(key = "header:$fileIndex:${diff.path}", contentType = "header") {
                        val added = diff.change.added
                        val removed = diff.change.removed
                        Row(
                            Modifier
                                .fillMaxWidth()
                                .background(MaterialTheme.colorScheme.surfaceContainerHigh)
                                .padding(12.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Text(
                                diff.path,
                                style = MaterialTheme.typography.titleSmall,
                                fontFamily = FontFamily.Monospace,
                                modifier = Modifier.weight(1f),
                            )
                            if (added > 0 || removed > 0) {
                                Text(
                                    "+$added \u2212$removed",
                                    style = MaterialTheme.typography.labelMedium,
                                    fontFamily = FontFamily.Monospace,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                    val change = diff.change
                    when (change.type) {
                        "text" -> {
                            val lines = bodies[fileIndex]
                            items(lines.size, key = { lineIndex -> "line:$fileIndex:$lineIndex" }, contentType = { "line" }) { lineIndex ->
                                val line = lines[lineIndex]
                                // Long lines wrap: each line scrolling on its own would lose its context.
                                Text(
                                    line,
                                    fontFamily = FontFamily.Monospace,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = if (line.startsWith("@@")) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .background(
                                            when {
                                                line.startsWith("+") -> addedBg
                                                line.startsWith("-") -> removedBg
                                                else -> Color.Transparent
                                            },
                                        )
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
}


/**
 * A unified diff without its file header: the header is everything before the first hunk, so a
 * changed line whose text starts with `--` or `++` stays. Falls back to raw lines if no hunk exists.
 */
fun diffBody(diff: String): List<String> {
    val lines = diff.lines()
    val body = lines.dropWhile { !it.startsWith("@@") }
    return if (body.isNotEmpty()) body else lines.filter { it.isNotEmpty() }
}
