package com.harnessgeek.app

import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.material.icons.outlined.AttachFile
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Image
import androidx.compose.material3.InputChip
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowUpward
import androidx.compose.material.icons.filled.Circle
import androidx.compose.material.icons.filled.Contrast
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.AddComment
import androidx.compose.material.icons.outlined.ArrowDropDown
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material.icons.outlined.Menu
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.VerticalDivider
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.temporal.ChronoUnit
import kotlinx.coroutines.launch

/** The backend state the drawer shows (architecture.md §6). */
enum class BackendStatus { Normal, Starting, NotRunning, Faulty, Updated }

/** Wide windows keep the drawer open beside the conversation (ui.md §1). */
private val PERMANENT_DRAWER_WIDTH = 840.dp

/** How far from the end the reader may be and still follow new content. */
private const val FOLLOW_SLACK_PX = 48

/** Waiting for an answer is shown in orange (ui.md §3). */
private val WaitingColor = Color(0xFFF57C00)

@Composable
fun ChatRoute(
    viewModel: ChatViewModel,
    backend: BackendStatus,
    openSettings: () -> Unit,
    openBackend: () -> Unit,
    openDiff: (List<Long>) -> Unit,
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val snackbar = remember { SnackbarHostState() }
    LaunchedEffect(viewModel) { viewModel.messages.collect { snackbar.showSnackbar(it) } }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val wide = maxWidth >= PERMANENT_DRAWER_WIDTH
        val drawerState = rememberDrawerState(DrawerValue.Closed)
        val scope = rememberCoroutineScope()
        val drawer: @Composable () -> Unit = {
            Drawer(
                state = state,
                backend = backend,
                open = { id ->
                    viewModel.open(id)
                    scope.launch { drawerState.close() }
                },
                newChat = {
                    viewModel.newChat()
                    scope.launch { drawerState.close() }
                },
                rename = viewModel::rename,
                compact = viewModel::compact,
                delete = viewModel::delete,
                openSettings = openSettings,
                openBackend = openBackend,
            )
        }
        val page: @Composable () -> Unit = {
            ChatPage(
                state = state,
                viewModel = viewModel,
                snackbar = snackbar,
                openMenu = if (wide) null else ({ scope.launch { drawerState.open() } }),
                openSettings = openSettings,
                openDiff = openDiff,
            )
        }
        if (wide) {
            Row(Modifier.fillMaxSize()) {
                Surface(Modifier.width(300.dp).fillMaxHeight(), color = MaterialTheme.colorScheme.surfaceContainerLow) { drawer() }
                VerticalDivider()
                Box(Modifier.weight(1f)) { page() }
            }
        } else {
            BackHandler(enabled = drawerState.isOpen) { scope.launch { drawerState.close() } }
            ModalNavigationDrawer(
                drawerState = drawerState,
                drawerContent = { ModalDrawerSheet(Modifier.widthIn(max = 320.dp)) { drawer() } },
            ) { page() }
        }
    }
}

@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun ChatPage(
    state: ChatState,
    viewModel: ChatViewModel,
    snackbar: SnackbarHostState,
    openMenu: (() -> Unit)?,
    openSettings: () -> Unit,
    openDiff: (List<Long>) -> Unit,
) {
    var renaming by remember { mutableStateOf(false) }
    val untitled = stringResource(R.string.chat_untitled)
    Scaffold(
        snackbarHost = { SnackbarHost(snackbar) },
        topBar = {
            TopAppBar(
                navigationIcon = {
                    if (openMenu != null) {
                        IconButton(onClick = openMenu) { Icon(Icons.Outlined.Menu, stringResource(R.string.chat_history)) }
                    }
                },
                title = {
                    Column(
                        Modifier.clickable(enabled = state.session != null) { renaming = true },
                    ) {
                        Text(
                            state.session?.title?.ifEmpty { null } ?: untitled,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            listOfNotNull(state.agentName, state.modelRef?.substringAfter('/')).joinToString(" · "),
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                },
                actions = {
                    IconButton(onClick = viewModel::newChat) { Icon(Icons.Outlined.AddComment, stringResource(R.string.chat_new)) }
                },
            )
        },
        bottomBar = {
            Column(Modifier.navigationBarsPadding().imePadding()) {
                if (state.running) RunningBar(state, viewModel::stop)
                InputArea(state, viewModel, openSettings)
            }
        },
    ) { padding ->
        Box(Modifier.fillMaxSize().padding(padding)) {
            val items = remember(state.timeline) { state.timeline.items() }
            if (items.isEmpty() && !state.loading) {
                EmptyChat()
            } else {
                Conversation(items, state, viewModel, openDiff)
            }
        }
    }
    val session = state.session
    if (renaming && session != null) {
        RenameDialog(session.title, close = { renaming = false }) { viewModel.rename(session.id, it) }
    }
}

@Composable
private fun Conversation(items: List<ChatItem>, state: ChatState, viewModel: ChatViewModel, openDiff: (List<Long>) -> Unit) {
    val list = rememberLazyListState()
    // The list runs bottom-up, so new content stays in view while the reader is at the end.
    val reversed = remember(items) { items.asReversed() }
    // Read before the new items are laid out: a reader at the end follows new content, which the
    // list would otherwise keep below by anchoring on the item that was in view.
    val follow = remember(items) { list.firstVisibleItemIndex == 0 && list.firstVisibleItemScrollOffset < FOLLOW_SLACK_PX }
    LaunchedEffect(items) { if (follow) list.requestScrollToItem(0) }
    LaunchedEffect(list, state.more) {
        snapshotFlow { list.layoutInfo.visibleItemsInfo.lastOrNull()?.index }
            .collect { last -> if (last != null && last >= reversed.size - 3) viewModel.loadOlder() }
    }
    LazyColumn(
        state = list,
        reverseLayout = true,
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.Bottom),
    ) {
        items(reversed, key = { it.key }) { item ->
            ChatItemView(item, state.running, viewModel, openDiff)
        }
    }
}

@Composable
private fun EmptyChat() {
    Column(
        Modifier.fillMaxSize(),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        // The launcher icon's two layers, as the launcher masks them.
        Box(Modifier.size(96.dp).clip(CircleShape)) {
            Image(painterResource(R.drawable.ic_launcher_background), contentDescription = null, modifier = Modifier.fillMaxSize())
            Image(painterResource(R.drawable.ic_launcher_foreground), contentDescription = null, modifier = Modifier.fillMaxSize())
        }
        Spacer(Modifier.size(12.dp))
        Text(stringResource(R.string.chat_empty), style = MaterialTheme.typography.titleMedium)
    }
}

@Composable
private fun RunningBar(state: ChatState, stop: () -> Unit) {
    val streaming = state.timeline.streaming
    val label = when {
        state.session?.state == "queued" -> stringResource(R.string.chat_queued)
        state.timeline.activeTool() != null -> stringResource(R.string.chat_running_tool, state.timeline.activeTool()!!)
        streaming != null && streaming.text.isEmpty() && streaming.thinking.isNotEmpty() -> stringResource(R.string.chat_thinking)
        else -> stringResource(R.string.chat_running)
    }
    Row(
        Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(Icons.Filled.Circle, null, Modifier.size(10.dp), tint = MaterialTheme.colorScheme.primary)
        Spacer(Modifier.width(8.dp))
        Text(label, style = MaterialTheme.typography.labelLarge, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
        IconButton(onClick = stop) { Icon(Icons.Filled.Stop, stringResource(R.string.chat_stop)) }
    }
}

@Composable
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
private fun InputArea(state: ChatState, viewModel: ChatViewModel, openSettings: () -> Unit) {
    val input = rememberTextFieldState()
    val text = input.text
    var expanded by rememberSaveable { mutableStateOf(false) }
    var sheet by remember { mutableStateOf<String?>(null) }
    var attachMenu by remember { mutableStateOf(false) }
    val files = remember { mutableStateListOf<PendingAttachment>() }
    val pickImage = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
        uri?.let { files += viewModel.describe(it, image = true) }
    }
    val pickFile = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        uri?.let { files += viewModel.describe(it, image = false) }
    }
    val focus = remember { FocusRequester() }
    val shape = RoundedCornerShape(24.dp)
    val container = MaterialTheme.colorScheme.surfaceContainerHigh
    if (!state.hasModel && state.loaded) {
        Surface(
            onClick = openSettings,
            shape = shape,
            color = container,
            modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
        ) {
            Text(
                stringResource(R.string.chat_no_model),
                color = MaterialTheme.colorScheme.primary,
                modifier = Modifier.padding(horizontal = 20.dp, vertical = 16.dp),
            )
        }
        return
    }
    if (!expanded) {
        Surface(
            onClick = { expanded = true },
            shape = shape,
            color = container,
            modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
        ) {
            Row(Modifier.padding(horizontal = 12.dp, vertical = 14.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(Icons.Outlined.Add, null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
                Spacer(Modifier.width(12.dp))
                Text(stringResource(R.string.chat_tap_to_send), color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        return
    }
    var focused by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) { focus.requestFocus() }
    val waiting = state.session?.state == "waiting"
    val canSend = (text.isNotBlank() || files.isNotEmpty()) && !state.sending
    val submit = {
        val message = text.toString().trim()
        when {
            !canSend -> Unit
            waiting -> {
                viewModel.answer(message)
                input.clearText()
            }
            else -> viewModel.send(message, files.toList()) {
                input.clearText()
                files.clear()
            }
        }
    }
    Surface(shape = shape, color = container, modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp)) {
        Column(Modifier.padding(start = 16.dp, end = 8.dp, top = 12.dp, bottom = 4.dp)) {
            if (files.isNotEmpty()) {
                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    files.forEach { file ->
                        InputChip(
                            selected = false,
                            onClick = { files.remove(file) },
                            label = { Text(file.name, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                            leadingIcon = { Icon(if (file.image) Icons.Outlined.Image else Icons.Outlined.AttachFile, null, Modifier.size(18.dp)) },
                            trailingIcon = { Icon(Icons.Outlined.Close, stringResource(R.string.chat_remove_attachment), Modifier.size(18.dp)) },
                        )
                    }
                }
            }
            Box {
                if (text.isEmpty()) {
                    Text(
                        stringResource(R.string.chat_placeholder, state.modelRef?.substringAfter('/') ?: "—"),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                BasicTextField(
                    state = input,
                    textStyle = MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface),
                    cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                    lineLimits = TextFieldLineLimits.MultiLine(maxHeightInLines = 8),
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 24.dp)
                        .focusRequester(focus)
                        // The first report is "not focused" before the request lands: only a focus lost collapses.
                        .onFocusChanged {
                            if (it.isFocused) {
                                focused = true
                            } else if (focused && text.isEmpty() && sheet == null) {
                                expanded = false
                            }
                        },
                )
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                // Attachments go with a new message only, never with an answer or an interjection.
                Box {
                    IconButton(onClick = { attachMenu = true }, enabled = !waiting && !state.running) {
                        Icon(Icons.Outlined.Add, stringResource(R.string.chat_attach))
                    }
                    DropdownMenu(expanded = attachMenu, onDismissRequest = { attachMenu = false }) {
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.chat_attach_image)) },
                            leadingIcon = { Icon(Icons.Outlined.Image, null) },
                            // A model that cannot see images gets no image option (ui.md §2.2).
                            enabled = state.model?.vision == true,
                            onClick = {
                                attachMenu = false
                                pickImage.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                            },
                        )
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.chat_attach_file)) },
                            leadingIcon = { Icon(Icons.Outlined.AttachFile, null) },
                            onClick = {
                                attachMenu = false
                                pickFile.launch(arrayOf("*/*"))
                            },
                        )
                    }
                }
                FilterChip(
                    selected = state.thinking && state.canThink,
                    onClick = { viewModel.setThinking(!state.thinking) },
                    enabled = state.canThink,
                    label = { Text(stringResource(R.string.chat_thinking_switch)) },
                )
                AssistChip(
                    onClick = { sheet = "model" },
                    label = { Text(stringResource(R.string.chat_model)) },
                    trailingIcon = { Icon(Icons.Outlined.ArrowDropDown, null, Modifier.size(18.dp)) },
                )
                AssistChip(
                    onClick = { sheet = "agent" },
                    label = { Text(stringResource(R.string.chat_agent)) },
                    trailingIcon = { Icon(Icons.Outlined.ArrowDropDown, null, Modifier.size(18.dp)) },
                )
                Spacer(Modifier.weight(1f))
                if (state.running && text.isBlank() && files.isEmpty()) {
                    IconButton(onClick = viewModel::stop) { Icon(Icons.Filled.Stop, stringResource(R.string.chat_stop)) }
                } else {
                    val enabled = canSend
                    IconButton(
                        onClick = submit,
                        enabled = enabled,
                        modifier = Modifier.clip(CircleShape).background(
                            if (enabled) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.surfaceContainerHighest,
                        ),
                    ) {
                        Icon(
                            Icons.Filled.ArrowUpward,
                            stringResource(if (state.running) R.string.chat_interject else R.string.chat_send),
                            tint = if (enabled) MaterialTheme.colorScheme.onPrimary else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
    when (sheet) {
        "model" -> ModalBottomSheet(onDismissRequest = { sheet = null }) {
            LazyColumn(Modifier.navigationBarsPadding()) {
                state.providers.forEach { provider ->
                    items(provider.models, key = { "${provider.name}/${it.name}" }) { model ->
                        val reference = "${provider.name}/${model.name}"
                        ListItem(
                            headlineContent = { Text(model.name) },
                            supportingContent = { Text(provider.name) },
                            trailingContent = { if (reference == state.modelRef) Icon(Icons.Outlined.Check, null) },
                            modifier = Modifier.clickable {
                                viewModel.chooseModel(reference)
                                sheet = null
                            },
                        )
                    }
                }
            }
        }
        "agent" -> ModalBottomSheet(onDismissRequest = { sheet = null }) {
            LazyColumn(Modifier.navigationBarsPadding()) {
                items(state.agents, key = { it.name }) { agent ->
                    ListItem(
                        headlineContent = { Text(agent.name) },
                        supportingContent = { if (agent.description.isNotEmpty()) Text(agent.description) },
                        trailingContent = { if (agent.name == state.agentName) Icon(Icons.Outlined.Check, null) },
                        modifier = Modifier.clickable {
                            viewModel.chooseAgent(agent.name)
                            sheet = null
                        },
                    )
                }
            }
        }
    }
}

@Composable
@OptIn(ExperimentalFoundationApi::class)
private fun Drawer(
    state: ChatState,
    backend: BackendStatus,
    open: (String) -> Unit,
    newChat: () -> Unit,
    rename: (String, String) -> Unit,
    compact: (String) -> Unit,
    delete: (String) -> Unit,
    openSettings: () -> Unit,
    openBackend: () -> Unit,
) {
    var menuFor by remember { mutableStateOf<String?>(null) }
    var renaming by remember { mutableStateOf<SessionSummary?>(null) }
    var deleting by remember { mutableStateOf<SessionSummary?>(null) }
    val groups = remember(state.sessions) { groupByDay(state.sessions) }
    Column(Modifier.fillMaxHeight().padding(top = 8.dp)) {
        ListItem(
            headlineContent = { Text(stringResource(R.string.chat_new)) },
            leadingContent = { Icon(Icons.Outlined.AddComment, null) },
            modifier = Modifier.clickable(onClick = newChat),
        )
        LazyColumn(Modifier.weight(1f)) {
            groups.forEach { (group, sessions) ->
                item(key = "g$group") {
                    Text(
                        stringResource(group),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(start = 16.dp, top = 16.dp, bottom = 4.dp),
                    )
                }
                items(sessions, key = { it.id }) { session ->
                    Box {
                        val selected = session.id == state.sessionId
                        Row(
                            Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 8.dp)
                                .clip(RoundedCornerShape(24.dp))
                                .background(if (selected) MaterialTheme.colorScheme.secondaryContainer else Color.Transparent)
                                .combinedClickable(onClick = { open(session.id) }, onLongClick = { menuFor = session.id })
                                .padding(horizontal = 16.dp, vertical = 12.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            SessionBadge(session)
                            Text(
                                session.title.ifEmpty { stringResource(R.string.chat_untitled) },
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                style = MaterialTheme.typography.bodyLarge,
                            )
                        }
                        DropdownMenu(expanded = menuFor == session.id, onDismissRequest = { menuFor = null }) {
                            DropdownMenuItem(text = { Text(stringResource(R.string.chat_rename)) }, onClick = {
                                menuFor = null
                                renaming = session
                            })
                            DropdownMenuItem(text = { Text(stringResource(R.string.chat_compact)) }, onClick = {
                                menuFor = null
                                compact(session.id)
                            })
                            DropdownMenuItem(text = { Text(stringResource(R.string.chat_delete)) }, onClick = {
                                menuFor = null
                                deleting = session
                            })
                        }
                    }
                }
            }
        }
        HorizontalDivider()
        Row(Modifier.fillMaxWidth().padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Row(
                Modifier.weight(1f).clickable(onClick = openSettings).padding(16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(Icons.Outlined.Settings, null)
                Spacer(Modifier.width(12.dp))
                Text(stringResource(R.string.settings_title))
            }
            Row(
                Modifier.clickable(onClick = openBackend).padding(16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(Icons.Filled.Circle, null, Modifier.size(10.dp), tint = backendColor(backend))
                Spacer(Modifier.width(6.dp))
                Text(stringResource(backendLabel(backend)), style = MaterialTheme.typography.labelLarge)
            }
        }
    }
    renaming?.let { session ->
        RenameDialog(session.title, close = { renaming = null }) { rename(session.id, it) }
    }
    deleting?.let { session ->
        AlertDialog(
            onDismissRequest = { deleting = null },
            title = { Text(stringResource(R.string.chat_delete_title)) },
            text = { Text(session.title.ifEmpty { stringResource(R.string.chat_untitled) }) },
            confirmButton = {
                TextButton(onClick = {
                    deleting = null
                    delete(session.id)
                }) { Text(stringResource(R.string.chat_delete)) }
            },
            dismissButton = { TextButton(onClick = { deleting = null }) { Text(stringResource(R.string.action_cancel)) } },
        )
    }
}

@Composable
private fun SessionBadge(session: SessionSummary) {
    val (icon, tint) = when {
        session.state == "running" || session.state == "queued" -> Icons.Filled.Circle to MaterialTheme.colorScheme.primary
        session.state == "waiting" -> Icons.Filled.Contrast to WaitingColor
        session.automated -> Icons.Outlined.Schedule to MaterialTheme.colorScheme.onSurfaceVariant
        else -> return
    }
    Icon(icon, null, Modifier.size(if (icon == Icons.Filled.Circle) 10.dp else 16.dp), tint = tint)
    Spacer(Modifier.width(10.dp))
}

@Composable
private fun backendColor(status: BackendStatus): Color = when (status) {
    BackendStatus.Normal -> Color(0xFF2E7D32)
    BackendStatus.Starting -> WaitingColor
    BackendStatus.Updated -> MaterialTheme.colorScheme.primary
    BackendStatus.NotRunning, BackendStatus.Faulty -> MaterialTheme.colorScheme.error
}

private fun backendLabel(status: BackendStatus): Int = when (status) {
    BackendStatus.Normal -> R.string.backend_normal
    BackendStatus.Starting -> R.string.backend_starting
    BackendStatus.NotRunning -> R.string.backend_not_running
    BackendStatus.Faulty -> R.string.backend_faulty
    BackendStatus.Updated -> R.string.backend_updated
}

@Composable
fun RenameDialog(current: String, close: () -> Unit, save: (String) -> Unit) {
    var title by remember { mutableStateOf(current) }
    AlertDialog(
        onDismissRequest = close,
        title = { Text(stringResource(R.string.chat_rename)) },
        text = { OutlinedTextField(title, { title = it }, singleLine = true) },
        confirmButton = {
            TextButton(onClick = {
                close()
                save(title.trim())
            }, enabled = title.isNotBlank()) { Text(stringResource(R.string.action_save)) }
        },
        dismissButton = { TextButton(onClick = close) { Text(stringResource(R.string.action_cancel)) } },
    )
}

/** Sessions by last activity: today, yesterday, the last 7 days and earlier (ui.md §3). */
private fun groupByDay(sessions: List<SessionSummary>): List<Pair<Int, List<SessionSummary>>> {
    val zone = ZoneId.systemDefault()
    val today = LocalDate.now(zone)
    return sessions.groupBy { session ->
        val day = Instant.ofEpochMilli(session.updatedMs).atZone(zone).toLocalDate()
        when (ChronoUnit.DAYS.between(day, today)) {
            0L -> R.string.group_today
            1L -> R.string.group_yesterday
            in 2L..6L -> R.string.group_week
            else -> R.string.group_earlier
        }
    }.toList().sortedBy { (group, _) -> GROUP_ORDER.indexOf(group) }
}

private val GROUP_ORDER = listOf(R.string.group_today, R.string.group_yesterday, R.string.group_week, R.string.group_earlier)

