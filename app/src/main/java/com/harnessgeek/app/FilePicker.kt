package com.harnessgeek.app

import android.text.format.DateUtils
import android.text.format.Formatter
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.InsertDriveFile
import androidx.compose.material.icons.outlined.ArrowUpward
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.InputChip
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.core.view.WindowCompat
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

/** Where the picker opens: the phone's shared storage, as the agent's tools name it. */
private const val STORAGE = "/storage/emulated/0"

/**
 * The App's own file picker (ui.md §2.2): it browses the phone through the daemon, which reads
 * as root, so it shows the same files as the agent, and it hands back their full paths.
 */
@Composable
fun FilePicker(
    viewModel: ChatViewModel,
    close: () -> Unit,
    attachedPaths: Set<String> = emptySet(),
    pick: (List<String>) -> Unit,
) {
    // Navigation stack starts with [STORAGE]: Back pops the stack and closes immediately at root.
    var history by rememberSaveable { mutableStateOf(listOf(STORAGE)) }
    val path = history.lastOrNull() ?: STORAGE
    var folder by remember { mutableStateOf<Folder?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var chosen by rememberSaveable { mutableStateOf(emptyList<String>()) }
    val scope = rememberCoroutineScope()
    var loadingPage by remember(path) { mutableStateOf(false) }
    var pageError by remember(path) { mutableStateOf<String?>(null) }
    var attempt by remember { mutableIntStateOf(0) }
    var discarding by remember { mutableStateOf(false) }
    val leave = { if (chosen.isNotEmpty()) discarding = true else close() }
    val navigateTo: (String) -> Unit = { target ->
        if (target != path) history = history + target
    }
    val jumpToRoot: (String) -> Unit = { target ->
        history = listOf(target)
    }
    LaunchedEffect(path, attempt) {
        folder = null
        error = null
        viewModel.listFolder(path)
            .onSuccess { folder = it }
            .onFailure { failure ->
                if (failure is CancellationException) throw failure
                error = failureText(failure)
            }
    }
    Dialog(onDismissRequest = {
        if (history.size > 1) history = history.dropLast(1) else leave()
    }, properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
        // The picker draws under the status and navigation bars, whose icons take the page's contrast.
        val window = (LocalView.current.parent as? DialogWindowProvider)?.window
        val view = LocalView.current
        val light = !darkTheme()
        LaunchedEffect(window, light) {
            window?.let {
                val controller = WindowCompat.getInsetsController(it, view)
                controller.isAppearanceLightStatusBars = light
                controller.isAppearanceLightNavigationBars = light
            }
        }
        Surface(Modifier.fillMaxSize()) {
            Column(Modifier.windowInsetsPadding(WindowInsets.safeDrawing)) {
                Row(Modifier.fillMaxWidth().padding(end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClick = leave) { Icon(Icons.Outlined.Close, stringResource(R.string.action_cancel)) }
                    Column(Modifier.weight(1f)) {
                        Text(stringResource(R.string.files_title), style = MaterialTheme.typography.titleMedium)
                        Text(
                            compactPathLabel(path),
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    TextButton(
                        enabled = chosen.isNotEmpty(),
                        onClick = {
                            pick(chosen)
                            close()
                        },
                    ) { Text(stringResource(R.string.files_done, chosen.size)) }
                }
                Row(
                    Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState())
                        .padding(horizontal = 16.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    listOf(
                        R.string.files_storage to STORAGE,
                        R.string.files_downloads to "$STORAGE/Download",
                        R.string.files_root to "/",
                    ).forEach { (label, target) ->
                        FilterChip(selected = path == target, onClick = { jumpToRoot(target) }, label = { Text(stringResource(label)) })
                    }
                }
                if (chosen.isNotEmpty()) {
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState())
                            .padding(horizontal = 16.dp, vertical = 4.dp),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        chosen.forEach { selectedPath ->
                            InputChip(
                                selected = true,
                                onClick = { chosen = chosen - selectedPath },
                                label = { Text(selectedPath.substringAfterLast('/'), maxLines = 1, overflow = TextOverflow.Ellipsis) },
                                trailingIcon = { Icon(Icons.Outlined.Close, stringResource(R.string.chat_remove_attachment)) },
                            )
                        }
                    }
                }
                HorizontalDivider()
                val shown = folder
                when {
                    error != null -> Column(Modifier.padding(16.dp)) {
                        Text(error.orEmpty(), color = MaterialTheme.colorScheme.error)
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            TextButton(onClick = { attempt++ }) { Text(stringResource(R.string.chat_retry)) }
                            parentOf(path)?.let { parent ->
                                TextButton(onClick = { navigateTo(parent) }) { Text(stringResource(R.string.files_up)) }
                            }
                        }
                    }
                    shown == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
                    else -> FolderList(
                        folder = shown,
                        chosen = chosen,
                        attachedPaths = attachedPaths,
                        loading = loadingPage,
                        pageError = pageError,
                        onToggle = { target, on -> chosen = if (on) (chosen + target).distinct() else chosen - target },
                        open = navigateTo,
                    ) {
                        if (!loadingPage && shown.next != null) {
                            loadingPage = true
                            pageError = null
                            scope.launch {
                                try {
                                    val page = viewModel.listFolder(shown.path, shown.next).getOrThrow()
                                    if (folder === shown && path == shown.path) {
                                        folder = page.copy(entries = (shown.entries + page.entries).distinctBy { it.name })
                                    }
                                } catch (cancelled: CancellationException) {
                                    throw cancelled
                                } catch (failure: Exception) {
                                    if (folder === shown && path == shown.path) pageError = failureText(failure)
                                } finally {
                                    loadingPage = false
                                }
                            }
                        }
                    }
                }
            }
        }
        if (discarding) {
            AlertDialog(
                onDismissRequest = { discarding = false },
                title = { Text(pluralStringResource(R.plurals.files_discard, chosen.size, chosen.size)) },
                confirmButton = { TextButton(onClick = close) { Text(stringResource(R.string.settings_discard)) } },
                dismissButton = { TextButton(onClick = { discarding = false }) { Text(stringResource(R.string.action_cancel)) } },
            )
        }
    }
}

/** Shows the current folder name even in deep paths by keeping the trailing segments. */
private fun compactPathLabel(path: String): String {
    if (path.length <= 36) return path
    val tail = path.takeLast(34)
    val slash = tail.indexOf('/')
    return if (slash in 0 until tail.length - 1) "\u2026${tail.substring(slash)}" else "\u2026$tail"
}

/** The folder above [path]. The picker owns the path it shows, so it alone works out the way up. */
internal fun parentOf(path: String): String? =
    path.trimEnd('/').takeIf { it.isNotEmpty() }?.substringBeforeLast('/', "")?.ifEmpty { "/" }

@Composable
private fun FolderList(
    folder: Folder,
    chosen: List<String>,
    attachedPaths: Set<String>,
    loading: Boolean,
    pageError: String?,
    onToggle: (String, Boolean) -> Unit,
    open: (String) -> Unit,
    more: () -> Unit,
) {
    val context = LocalContext.current
    LazyColumn(Modifier.fillMaxSize()) {
        parentOf(folder.path)?.let { parent ->
            item(key = "..") {
                ListItem(
                    headlineContent = { Text(stringResource(R.string.files_up)) },
                    leadingContent = { Icon(Icons.Outlined.ArrowUpward, null) },
                    modifier = Modifier.clickable { open(parent) },
                )
            }
        }
        items(folder.entries, key = { it.name }, contentType = { it.folder }) { entry ->
            val full = if (folder.path.endsWith("/")) folder.path + entry.name else "${folder.path}/${entry.name}"
            val alreadyAttached = full in attachedPaths
            val selected = alreadyAttached || full in chosen
            val details = if (entry.folder) {
                null
            } else {
                listOfNotNull(
                    entry.size?.let { Formatter.formatShortFileSize(context, it) },
                    entry.modifiedMs?.let { DateUtils.formatDateTime(context, it, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME) },
                ).joinToString(" · ")
            }
            ListItem(
                headlineContent = { Text(entry.name, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                supportingContent = details?.let { { Text(it) } },
                leadingContent = {
                    Icon(if (entry.folder) Icons.Outlined.Folder else Icons.AutoMirrored.Outlined.InsertDriveFile, null)
                },
                trailingContent = if (entry.folder) null else ({
                    Checkbox(checked = selected, enabled = !alreadyAttached, onCheckedChange = null)
                }),
                modifier = if (entry.folder) {
                    Modifier.clickable { open(full) }
                } else {
                    Modifier.toggleable(value = selected, enabled = !alreadyAttached, role = Role.Checkbox) { on ->
                        onToggle(full, on)
                    }
                },
            )
        }
        if (folder.entries.isEmpty() && folder.next == null) {
            item(key = "empty") {
                Text(
                    stringResource(R.string.files_empty),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(16.dp),
                )
            }
        }
        if (folder.next != null) {
            item(key = "more") {
                Column(Modifier.padding(horizontal = 16.dp)) {
                    pageError?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                    TextButton(onClick = more, enabled = !loading) {
                        Text(stringResource(if (loading) R.string.files_loading_more else R.string.files_more))
                    }
                }
            }
        }
    }
}

