package com.harnessgeek.app

import androidx.compose.ui.graphics.luminance
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.material.icons.outlined.Share
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.foundation.text.selection.SelectionContainer
import android.content.ClipData
import android.content.Intent
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.automirrored.outlined.HelpOutline
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Block
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.ExpandLess
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.outlined.AttachFile
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ListItem
import androidx.compose.material3.ModalBottomSheet
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** Added and removed line counts are green and red, like any diff. */
/** Whether the theme is dark, read from its surface: colours that carry meaning need a variant per theme. */
@Composable
@ReadOnlyComposable
fun darkTheme(): Boolean = MaterialTheme.colorScheme.surface.luminance() < 0.5f

// Each pair keeps at least 4.5:1 against its theme's surfaces (WCAG 2.2, text contrast).
val AddedColor: Color @Composable @ReadOnlyComposable get() = if (darkTheme()) Color(0xFF81C995) else Color(0xFF2E7D32)
val RemovedColor: Color @Composable @ReadOnlyComposable get() = if (darkTheme()) Color(0xFFF28B82) else Color(0xFFC62828)

private val PrettyJson = Json { prettyPrint = true }

@Composable
internal fun ChatItemView(
    item: ChatItem,
    running: Boolean,
    viewModel: ChatViewModel,
    imageOwner: ChatImageOwner?,
    openDiff: (List<Long>) -> Unit,
    focusAnswer: () -> Unit,
    endsTurn: Boolean = false,
) {
    when (item) {
        is ChatItem.User -> UserBubble(item, running, viewModel, imageOwner)
        is ChatItem.Thinking -> ThinkingRow(item)
        is ChatItem.Reply -> ReplyBlock(item, running, endsTurn, viewModel)
        is ChatItem.Tool -> ToolRow(item, viewModel, imageOwner, openDiff)
        is ChatItem.Ask -> AskCard(item, focusAnswer) { viewModel.answer(it, item.callId) }
        is ChatItem.Summary -> SummaryDivider(item)
        is ChatItem.Ended -> EndedRow(item, running, viewModel::retry)
        is ChatItem.Folded -> FoldedRows(item, running, viewModel, imageOwner, openDiff, focusAnswer)
    }
}

@Composable
private fun FoldedRows(
    item: ChatItem.Folded,
    running: Boolean,
    viewModel: ChatViewModel,
    imageOwner: ChatImageOwner?,
    openDiff: (List<Long>) -> Unit,
    focusAnswer: () -> Unit,
) {
    var open by rememberSaveable(item.key) { mutableStateOf(false) }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.clickable { open = !open }.padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(
                pluralStringResource(R.plurals.chat_folded_steps, item.items.size, item.items.size),
                style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Icon(if (open) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (open) item.items.forEach { ChatItemView(it, running, viewModel, imageOwner, openDiff, focusAnswer) }
    }
}

@Composable
private fun rememberCopy(): (String) -> Unit {
    val clipboard = LocalClipboard.current
    val scope = rememberCoroutineScope()
    return { text -> scope.launch { clipboard.setClipEntry(ClipEntry(ClipData.newPlainText("HarnessGeek", text))) } }
}

@Composable
@OptIn(ExperimentalFoundationApi::class)
private fun UserBubble(item: ChatItem.User, running: Boolean, viewModel: ChatViewModel, imageOwner: ChatImageOwner?) {
    var actions by remember { mutableStateOf(false) }
    val copy = rememberCopy()
    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
        Column(horizontalAlignment = Alignment.End) {
            if (item.automated) {
                Text(
                    stringResource(R.string.chat_automated),
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            item.attachments.forEachIndexed { index, name ->
                val label = attachmentLabel(name)
                if (!item.pending && imageOwner != null && isImageAttachment(name)) {
                    ChatThumbnail(viewModel.thumbnails, imageOwner, item.seq, index, label, screenshot = false)
                    Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                } else {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Outlined.AttachFile, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                        Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
            val bubble = RoundedCornerShape(20.dp, 4.dp, 20.dp, 20.dp)
            Surface(
                shape = bubble,
                color = MaterialTheme.colorScheme.primaryContainer,
                // A long press selects text; a tap shows the message's actions, once it is recorded.
                modifier = Modifier.widthIn(max = 320.dp).clip(bubble).clickable(enabled = !item.pending) { actions = !actions },
            ) {
                SelectionContainer {
                    Text(item.text, color = MaterialTheme.colorScheme.onPrimaryContainer, modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp))
                }
            }
            // Sent during a run: the note stays until the model replies after it.
            if (item.awaiting) {
                Text(
                    stringResource(R.string.chat_awaiting),
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 2.dp, end = 4.dp),
                )
            }
            if (actions) {
                Row {
                    ActionIcon(Icons.Outlined.ContentCopy, stringResource(R.string.action_copy)) { copy(item.text) }
                    // An automation's message and one sent during a run are not the user's to rewrite.
                    // The edit happens in the input, in place of what it held.
                    if (!item.automated && !running) {
                        ActionIcon(Icons.Outlined.Edit, stringResource(R.string.chat_edit_resend)) {
                            actions = false
                            viewModel.startEdit(item.seq, item.text)
                        }
                    }
                }
            }
        }
    }
}

/** A small, quiet action button under a message. */
@Composable
private fun ActionIcon(icon: ImageVector, description: String, onClick: () -> Unit) {
    IconButton(onClick = onClick, modifier = Modifier.size(36.dp)) {
        Icon(icon, description, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
private fun ThinkingRow(item: ChatItem.Thinking) {
    var open by rememberSaveable(item.key) { mutableStateOf(false) }
    val label = when {
        item.live -> stringResource(R.string.chat_thinking)
        item.millis != null -> stringResource(R.string.chat_thought_for, ((item.millis + 500) / 1000).coerceAtLeast(1))
        else -> stringResource(R.string.chat_thought)
    }
    Column {
        Row(Modifier.clickable { open = !open }.padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(label, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Icon(if (open) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (open) {
            Row(Modifier.height(IntrinsicSize.Min)) {
                Box(Modifier.width(2.dp).fillMaxHeight().background(MaterialTheme.colorScheme.outlineVariant))
                Text(
                    item.text,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(start = 10.dp),
                )
            }
        }
    }
}

@Composable
@OptIn(ExperimentalFoundationApi::class, ExperimentalMaterial3Api::class)
private fun ReplyBlock(item: ChatItem.Reply, running: Boolean, endsTurn: Boolean, viewModel: ChatViewModel) {
    var regenerating by remember { mutableStateOf(false) }
    val copy = rememberCopy()
    val context = LocalContext.current
    val share = stringResource(R.string.chat_export)
    val noModel = stringResource(R.string.chat_no_model)
    // A long press selects text with the system's copy tools; the reply's own actions sit below
    // the reply that closes its turn.
    Column(Modifier.fillMaxWidth()) {
        SelectionContainer { MarkdownText(item.text) }
        if (!item.complete && !item.live) {
            Text(stringResource(R.string.chat_incomplete), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (endsTurn && !item.live) {
            Row {
                ActionIcon(Icons.Outlined.ContentCopy, stringResource(R.string.action_copy)) { copy(item.text) }
                if (!running) {
                    ActionIcon(Icons.Outlined.Refresh, stringResource(R.string.chat_regenerate)) {
                        // With no model to choose, a sheet would open empty: say why instead.
                        if (viewModel.state.value.hasModel) regenerating = true else viewModel.notice(noModel)
                    }
                }
                ActionIcon(Icons.Outlined.Share, share) {
                    val send = Intent(Intent.ACTION_SEND).setType("text/markdown").putExtra(Intent.EXTRA_TEXT, item.text)
                    context.startActivity(Intent.createChooser(send, share))
                }
            }
        }
    }
    if (regenerating) {
        val state by viewModel.state.collectAsStateWithLifecycle()
        // A pick slides the sheet away as a swipe does, then removes it.
        val sheetState = rememberModalBottomSheetState()
        val sheetScope = rememberCoroutineScope()
        ModalBottomSheet(onDismissRequest = { regenerating = false }, sheetState = sheetState) {
            Text(
                stringResource(R.string.chat_regenerate_with),
                style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.padding(horizontal = 24.dp, vertical = 8.dp),
            )
            val later = remember { viewModel.turnsAfter(item.seq) }
            if (later > 0) {
                Text(
                    pluralStringResource(R.plurals.chat_regenerate_removes, later, later),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.padding(horizontal = 24.dp),
                )
            }
            LazyColumn(Modifier.navigationBarsPadding()) {
                state.providers.forEach { provider ->
                    items(provider.availableModels, key = { "${provider.name}/${it.name}" }) { model ->
                        val reference = "${provider.name}/${model.name}"
                        ListItem(
                            headlineContent = { Text(model.name) },
                            supportingContent = { Text(provider.name) },
                            trailingContent = { if (reference == state.modelRef) Icon(Icons.Outlined.Check, null) },
                            modifier = Modifier.clickable {
                                viewModel.regenerate(item.seq, reference.takeIf { it != state.modelRef })
                                sheetScope.launch { sheetState.hide() }.invokeOnCompletion { regenerating = false }
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ToolRow(item: ChatItem.Tool, viewModel: ChatViewModel, imageOwner: ChatImageOwner?, openDiff: (List<Long>) -> Unit) {
    var open by rememberSaveable(item.key) { mutableStateOf(false) }
    var full by remember { mutableStateOf<RecordBody.ToolResult?>(null) }
    val scope = rememberCoroutineScope()
    val result = full ?: item.result
    Column {
        Row(Modifier.fillMaxWidth().clickable { open = !open }.padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
            when (result?.outcome) {
                null -> CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                "ok" -> Icon(Icons.Outlined.Check, null, Modifier.size(18.dp), tint = AddedColor)
                "cancelled" -> Icon(Icons.Outlined.Block, null, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                else -> Icon(Icons.Outlined.Close, null, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.error)
            }
            Spacer(Modifier.width(8.dp))
            Text(
                "${item.tool} · ${toolSummary(item.arguments)}",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            if (item.diffs.isNotEmpty()) {
                Spacer(Modifier.width(8.dp))
                Row(Modifier.clickable { openDiff(item.diffs.map { it.seq }) }.padding(4.dp)) {
                    if (item.hasTextDiff) {
                        Text("+${item.added}", color = AddedColor, style = MaterialTheme.typography.labelLarge)
                        Spacer(Modifier.width(4.dp))
                        Text("−${item.removed}", color = RemovedColor, style = MaterialTheme.typography.labelLarge)
                    } else {
                        Text(stringResource(R.string.chat_file_changes), color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.labelLarge)
                    }
                }
            }
        }
        if (open) {
            Column(Modifier.padding(start = 26.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                CodeBox(stringResource(R.string.chat_arguments), pretty(item.arguments))
                if (result != null) {
                    CodeBox(stringResource(R.string.chat_result), pretty(result.output))
                    if (item.tool == "command") {
                        (result.output as? JsonObject)?.text("task_id")?.let { id ->
                            CommandTaskControls(id, viewModel)
                        }
                    }
                    val resultSeq = item.resultSeq
                    if (imageOwner != null && resultSeq != null) {
                        result.images.indices.forEach { index ->
                            ChatThumbnail(
                                viewModel.thumbnails, imageOwner, resultSeq, index,
                                stringResource(R.string.chat_screenshot), screenshot = true,
                            )
                        }
                    }
                    if (result.truncated && resultSeq != null) {
                        TextButton(onClick = {
                            scope.launch { (viewModel.record(resultSeq)?.body as? RecordBody.ToolResult)?.let { full = it } }
                        }) { Text(stringResource(R.string.chat_show_all)) }
                    }
                }
            }
        }
    }
}

@Composable
private fun CommandTaskControls(taskId: String, viewModel: ChatViewModel) {
    var snapshot by remember(taskId) { mutableStateOf<JsonObject?>(null) }
    var failure by remember(taskId) { mutableStateOf<String?>(null) }
    var cancelling by remember(taskId) { mutableStateOf(false) }
    var refresh by remember(taskId) { mutableStateOf(0) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(taskId, refresh) {
        failure = null
        try {
            do {
                val task = viewModel.commandTask(taskId)
                snapshot = task
                if (!task.runningCommand()) break
                delay(750)
            } while (true)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            failure = catalogFailure(error)
        }
    }
    val task = snapshot
    val output = task?.obj("command_output") ?: task?.obj("result")
    val text = listOfNotNull(output?.text("stdout"), output?.text("stderr"))
        .filter(String::isNotEmpty).joinToString("\n")
    if (text.isNotBlank()) CodeBox(stringResource(R.string.chat_command_output), text)
    output?.text("stdout_path")?.let { CodeBox("stdout", it) }
    output?.text("stderr_path")?.let { CodeBox("stderr", it) }
    failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    if (failure != null) {
        TextButton(onClick = { refresh++ }) { Text(stringResource(R.string.settings_retry)) }
    }
    if (task?.runningCommand() == true) {
        TextButton(
            enabled = !cancelling && task.bool("cancel_requested") != true,
            onClick = {
                cancelling = true
                scope.launch {
                    try {
                        snapshot = viewModel.commandTask(taskId, cancel = true)
                        refresh++
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (error: Exception) {
                        failure = catalogFailure(error)
                    } finally {
                        cancelling = false
                    }
                }
            },
        ) { Text(stringResource(R.string.chat_cancel_command)) }
    }
}

private fun JsonObject.runningCommand(): Boolean = when (text("state")) {
    "created", "queued", "running" -> true
    else -> false
}

private fun pretty(value: JsonElement): String = when {
    value is JsonPrimitive && value.isString -> value.content
    value is JsonNull -> ""
    else -> PrettyJson.encodeToString(JsonElement.serializer(), value)
}

@Composable
private fun CodeBox(label: String, text: String) {
    val copy = rememberCopy()
    Surface(shape = RoundedCornerShape(8.dp), color = MaterialTheme.colorScheme.surfaceContainerHigh, modifier = Modifier.fillMaxWidth()) {
        Column {
            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(start = 12.dp)) {
                Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
                IconButton(onClick = { copy(text) }) { Icon(Icons.Outlined.ContentCopy, stringResource(R.string.action_copy), Modifier.size(18.dp)) }
            }
            Box(Modifier.heightIn(max = 360.dp).verticalScroll(rememberScrollState()).horizontalScroll(rememberScrollState())) {
                Text(
                    text,
                    fontFamily = FontFamily.Monospace,
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.padding(start = 12.dp, end = 12.dp, bottom = 12.dp),
                )
            }
        }
    }
}

/**
 * A question from the model: its text, then its options as a list to pick from, the last row
 * for an answer of one's own. Once answered, the list stays with the answer checked.
 */
@Composable
private fun AskCard(item: ChatItem.Ask, focusAnswer: () -> Unit, answer: (String) -> Unit) {
    val open = item.answer == null && !item.cancelled
    Column(Modifier.fillMaxWidth()) {
        Row(verticalAlignment = Alignment.Top) {
            Icon(Icons.AutoMirrored.Outlined.HelpOutline, null, Modifier.padding(top = 2.dp).size(20.dp), tint = MaterialTheme.colorScheme.primary)
            Spacer(Modifier.width(8.dp))
            Text(item.question, style = MaterialTheme.typography.bodyLarge)
        }
        Spacer(Modifier.height(8.dp))
        HorizontalDivider()
        item.options.forEachIndexed { index, option ->
            AskOption("${index + 1}.", option, chosen = item.answer == option, enabled = open) { answer(option) }
            HorizontalDivider()
        }
        when {
            item.cancelled -> Text(
                stringResource(R.string.chat_ask_cancelled),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(vertical = 12.dp),
            )
            item.answer != null && item.answer !in item.options -> {
                AskOption("", item.answer, chosen = true, enabled = false) {}
                HorizontalDivider()
            }
            open -> {
                AskOption("", stringResource(R.string.chat_ask_other), chosen = false, enabled = true, choose = focusAnswer)
                HorizontalDivider()
            }
        }
    }
}

/** One row of a question's list: its number, its text, and a check once it is the answer. */
@Composable
private fun AskOption(number: String, text: String, chosen: Boolean, enabled: Boolean, choose: () -> Unit) {
    val color = if (enabled || chosen) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant
    Row(
        Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable(enabled = enabled, onClick = choose).padding(horizontal = 4.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (number.isNotEmpty()) {
            Text(number, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.width(28.dp))
        }
        Text(text, style = MaterialTheme.typography.bodyMedium, color = color, modifier = Modifier.weight(1f))
        when {
            chosen -> Icon(Icons.Outlined.Check, stringResource(R.string.chat_ask_chosen), Modifier.size(18.dp), tint = AddedColor)
            enabled -> Icon(Icons.AutoMirrored.Outlined.KeyboardArrowRight, null, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
private fun SummaryDivider(item: ChatItem.Summary) {
    var open by remember { mutableStateOf(false) }
    Row(Modifier.fillMaxWidth().clickable { open = true }.padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        HorizontalDivider(Modifier.weight(1f))
        Text(
            stringResource(R.string.chat_compacted),
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 12.dp),
        )
        HorizontalDivider(Modifier.weight(1f))
    }
    if (open) {
        AlertDialog(
            onDismissRequest = { open = false },
            title = { Text(stringResource(R.string.chat_summary)) },
            text = { Box(Modifier.verticalScroll(rememberScrollState())) { MarkdownText(item.text) } },
            confirmButton = { TextButton(onClick = { open = false }) { Text(stringResource(R.string.action_close)) } },
        )
    }
}

@Composable
private fun EndedRow(item: ChatItem.Ended, running: Boolean, retry: () -> Unit) {
    var details by remember { mutableStateOf(false) }
    Column {
        val cut = item.status == "completed"
        val color = if (cut) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.error
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Outlined.ErrorOutline, null, Modifier.size(18.dp), tint = color)
            Spacer(Modifier.width(8.dp))
            Text(
                when {
                    cut -> stringResource(R.string.chat_reply_cut)
                    item.status == "interrupted" -> stringResource(R.string.chat_interrupted)
                    else -> stringResource(R.string.chat_failed, if (item.cause != null) causeText(item.cause) else item.error.orEmpty())
                },
                color = color,
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.weight(1f, fill = false),
            )
            if (item.cause != null && item.error != null) {
                TextButton(onClick = { details = !details }) { Text(stringResource(R.string.chat_error_details)) }
            }
            if (item.retry && !running) {
                TextButton(onClick = retry) { Text(stringResource(R.string.chat_retry)) }
            }
        }
        if (details) {
            Text(
                item.error.orEmpty(),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(start = 26.dp),
            )
        }
    }
}

/** A model failure class in the user's words (architecture.md §4.1). */
@Composable
fun causeText(cause: String?): String = stringResource(
    when (cause) {
        "rate_limit" -> R.string.cause_rate_limit
        "quota" -> R.string.cause_quota
        "auth" -> R.string.cause_auth
        "content_filter" -> R.string.cause_content_filter
        "model_not_found" -> R.string.cause_model_not_found
        "context_overflow" -> R.string.cause_context_overflow
        "invalid_request" -> R.string.cause_invalid_request
        "overloaded" -> R.string.cause_overloaded
        "network" -> R.string.cause_network
        "unreachable" -> R.string.cause_unreachable
        "timeout" -> R.string.cause_timeout
        "stream" -> R.string.cause_stream
        "bad_output" -> R.string.cause_bad_output
        else -> R.string.cause_unknown
    },
)

@Composable
fun MarkdownText(source: String) {
    val blocks = remember(source) { Markdown.parse(source) }
    val linkColor = MaterialTheme.colorScheme.primary
    val codeBackground = MaterialTheme.colorScheme.surfaceContainerHigh
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        blocks.forEach { block ->
            when (block) {
                is Markdown.Block.Heading -> Text(
                    annotated(block.text, linkColor, codeBackground),
                    style = when (block.level) {
                        1 -> MaterialTheme.typography.titleLarge
                        2 -> MaterialTheme.typography.titleMedium
                        else -> MaterialTheme.typography.titleSmall
                    },
                )
                is Markdown.Block.Paragraph -> Text(annotated(block.text, linkColor, codeBackground), style = MaterialTheme.typography.bodyLarge)
                is Markdown.Block.Code -> CodeBox(block.language.ifEmpty { "code" }, block.text)
                is Markdown.Block.Quote -> Row(Modifier.height(IntrinsicSize.Min)) {
                    Box(Modifier.width(3.dp).fillMaxHeight().background(MaterialTheme.colorScheme.outlineVariant))
                    Text(
                        annotated(block.text, linkColor, codeBackground),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(start = 10.dp),
                    )
                }
                is Markdown.Block.Item -> Row(Modifier.padding(start = (block.depth * 16).dp)) {
                    Text(block.marker, modifier = Modifier.widthIn(min = 20.dp).padding(end = 6.dp), style = MaterialTheme.typography.bodyLarge)
                    Text(annotated(block.text, linkColor, codeBackground), style = MaterialTheme.typography.bodyLarge)
                }
                is Markdown.Block.Table -> MarkdownTable(block, linkColor, codeBackground)
                Markdown.Block.Rule -> HorizontalDivider()
            }
        }
    }
}

/** A pipe table: columns sized to their longest cell, scrolling sideways when wide. */
@Composable
private fun MarkdownTable(table: Markdown.Block.Table, linkColor: Color, codeBackground: Color) {
    val rows = listOf(table.header) + table.rows
    val columns = rows.maxOf { it.size }
    val widths = (0 until columns).map { column ->
        val longest = rows.maxOf { row -> row.getOrNull(column)?.length ?: 0 }
        (longest * 9 + 24).coerceIn(56, 240).dp
    }
    val border = MaterialTheme.colorScheme.outlineVariant
    val shape = RoundedCornerShape(8.dp)
    Box(Modifier.horizontalScroll(rememberScrollState()).clip(shape).border(1.dp, border, shape)) {
        Column {
            rows.forEachIndexed { index, row ->
                if (index > 0) HorizontalDivider(Modifier.width(widths.fold(0.dp) { sum, width -> sum + width }), color = border)
                Row(Modifier.background(if (index == 0) MaterialTheme.colorScheme.surfaceContainerHigh else Color.Transparent)) {
                    widths.forEachIndexed { column, width ->
                        Text(
                            annotated(Markdown.inline(row.getOrNull(column).orEmpty()), linkColor, codeBackground),
                            style = MaterialTheme.typography.bodyMedium,
                            fontWeight = if (index == 0) FontWeight.SemiBold else null,
                            modifier = Modifier.width(width).padding(horizontal = 10.dp, vertical = 8.dp),
                        )
                    }
                }
            }
        }
    }
}

private fun annotated(spans: List<Markdown.Span>, linkColor: Color, codeBackground: Color): AnnotatedString = buildAnnotatedString {
    spans.forEach { span ->
        val style = SpanStyle(
            fontWeight = if (Markdown.Style.Bold in span.styles) FontWeight.Bold else null,
            fontStyle = if (Markdown.Style.Italic in span.styles) FontStyle.Italic else null,
            fontFamily = if (Markdown.Style.Code in span.styles) FontFamily.Monospace else null,
            background = if (Markdown.Style.Code in span.styles) codeBackground else Color.Unspecified,
            textDecoration = if (Markdown.Style.Strike in span.styles) TextDecoration.LineThrough else null,
        )
        if (span.url != null) {
            withLink(LinkAnnotation.Url(span.url, TextLinkStyles(SpanStyle(color = linkColor, textDecoration = TextDecoration.Underline)))) {
                withStyle(style) { append(span.text) }
            }
        } else {
            withStyle(style) { append(span.text) }
        }
    }
}
