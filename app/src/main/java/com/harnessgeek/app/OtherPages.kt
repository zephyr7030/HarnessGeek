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
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import com.harnessgeek.ui.product.runtime.PublicResult
import com.harnessgeek.ui.product.tasks.TaskFilter
import com.harnessgeek.ui.product.tasks.TaskRepository
import com.harnessgeek.ui.product.tasks.TaskSummary
import com.harnessgeek.ui.tasks.TaskRow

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
    LaunchedEffect(seqs) { diffs = seqs.mapNotNull { viewModel.record(it)?.body as? RecordBody.Diff } }
    SimplePage(stringResource(R.string.diff_title), back) {
        val loaded = diffs
        if (loaded == null) {
            CircularProgressIndicator(Modifier.padding(24.dp))
            return@SimplePage
        }
        val scroll = rememberScrollState()
        LazyColumn(Modifier.fillMaxSize()) {
            loaded.forEach { diff ->
                item {
                    Text(
                        diff.path,
                        style = MaterialTheme.typography.titleSmall,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceContainerHigh).padding(12.dp),
                    )
                }
                val change = diff.change
                when (change.type) {
                    "text" -> items(diffBody(change.diff.orEmpty())) { line ->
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
                                .horizontalScroll(scroll)
                                .padding(horizontal = 12.dp),
                        )
                    }
                    "operation" -> item {
                        Text(
                            listOfNotNull(change.operation, change.destination?.let { "→ $it" }).joinToString(" "),
                            modifier = Modifier.padding(12.dp),
                        )
                    }
                    else -> item {
                        Text(
                            stringResource(R.string.diff_not_generated, change.reason.orEmpty()),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.padding(12.dp),
                        )
                    }
                }
                item { HorizontalDivider() }
            }
        }
    }
}

/** Background tasks, running first (ui.md §4); each opens its status and log. */
@Composable
fun TasksPage(tasks: TaskRepository, open: (String) -> Unit, back: () -> Unit) {
    var rows by remember { mutableStateOf<List<TaskSummary>?>(null) }
    var failed by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        val active = tasks.list(TaskFilter.Active)
        val ended = tasks.list(TaskFilter.Completed)
        if (active is PublicResult.Success && ended is PublicResult.Success) rows = active.value + ended.value else failed = true
    }
    SimplePage(stringResource(R.string.settings_tasks), back) {
        val loaded = rows
        when {
            failed -> Text(stringResource(R.string.tasks_failed), modifier = Modifier.padding(16.dp), color = MaterialTheme.colorScheme.error)
            loaded == null -> CircularProgressIndicator(Modifier.padding(24.dp))
            loaded.isEmpty() -> Text(stringResource(R.string.tasks_empty), modifier = Modifier.padding(16.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
            else -> LazyColumn { items(loaded, key = { it.taskId }) { row -> TaskRow(row) { open(row.taskId) } } }
        }
    }
}

/**
 * A unified diff without its file header: the header is everything before the first hunk, so a
 * changed line whose text starts with `--` or `++` stays.
 */
fun diffBody(diff: String): List<String> = diff.lines().dropWhile { !it.startsWith("@@") }
