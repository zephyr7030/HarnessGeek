package com.harnessgeek.app

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.ui.semantics.Role
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.ui.unit.Density
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.material.icons.filled.ArrowDownward
import androidx.compose.material3.SmallFloatingActionButton
import androidx.compose.animation.fadeOut
import androidx.compose.animation.fadeIn
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.foundation.gestures.horizontalDrag
import androidx.compose.foundation.gestures.awaitHorizontalTouchSlopOrCancellation
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.material.icons.outlined.AttachFile
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Image
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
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
import androidx.compose.ui.window.PopupProperties
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.material.icons.outlined.Lightbulb
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.offset
import kotlin.math.abs
import kotlin.math.roundToInt
import androidx.compose.runtime.mutableLongStateOf
import kotlinx.coroutines.delay
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowUpward
import androidx.compose.material.icons.filled.Circle
import androidx.compose.material.icons.filled.Contrast
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.AddComment
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material.icons.outlined.Menu
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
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
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.rememberUpdatedState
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

private const val RETRY_TICK_MILLIS = 250L

/** How far a swipe away from the drawer goes before it brings a new conversation in. */
private val NEW_CHAT_SWIPE = 120.dp

/** Waiting for an answer is shown in orange (ui.md §3). */
// At least 3:1 against the drawer in either theme (WCAG 2.2, non-text contrast).
private val WaitingColor: Color @Composable @ReadOnlyComposable get() = if (darkTheme()) Color(0xFFF57C00) else Color(0xFFE65100)

@Composable
fun ChatRoute(
    viewModel: ChatViewModel,
    backend: BackendStatus,
    openSettings: () -> Unit,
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
                // Edge to edge, the panel's colour runs under the system bars and its content stays clear of them.
                Surface(Modifier.width(300.dp).fillMaxHeight(), color = MaterialTheme.colorScheme.surfaceContainerLow) {
                    Box(Modifier.windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Vertical + WindowInsetsSides.Start))) { drawer() }
                }
                VerticalDivider()
                Box(Modifier.weight(1f)) { page() }
            }
        } else {
            // The drawer takes the screen as soon as it starts to move: focus and keyboard leave the input.
            val focusManager = LocalFocusManager.current
            LaunchedEffect(drawerState) {
                var closedAt = Float.NaN
                var cleared = false
                snapshotFlow { drawerState.currentOffset }.collect { offset ->
                    if (offset.isNaN()) return@collect
                    if (closedAt.isNaN() || offset < closedAt) closedAt = offset
                    val moving = offset > closedAt + 1f
                    if (moving && !cleared) focusManager.clearFocus(force = true)
                    cleared = moving
                }
            }
            ModalNavigationDrawer(
                drawerState = drawerState,
                // Given the drawer's state, the sheet follows a predictive back gesture and closes on it.
                drawerContent = { ModalDrawerSheet(drawerState, Modifier.widthIn(max = 320.dp)) { drawer() } },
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
    ) { padding ->
        // The input floats over the conversation, which scrolls on beneath it: only its own
        // rounded shape is drawn, so the messages show around its corners.
        var inputHeight by remember { mutableIntStateOf(0) }
        val inputSpace = with(LocalDensity.current) { inputHeight.toDp() }
        // The list and the input take the keyboard's room from one source in the same layout
        // pass, so they move together; the list's padding covers only the input itself.
        val keyboard = rememberKeyboardInset()
        // How far a swipe has pulled the conversation aside; the new one follows it in.
        val offset = remember { Animatable(0f) }
        val scope = rememberCoroutineScope()
        val threshold = with(LocalDensity.current) { NEW_CHAT_SWIPE.toPx() }
        // A conversation opened from the drawer fades in; one a swipe pulled in is in place already.
        val shown = remember { Animatable(1f) }
        var slid by remember { mutableStateOf(false) }
        LaunchedEffect(state.view) {
            if (slid) {
                slid = false
                offset.snapTo(0f)
            } else {
                shown.snapTo(0f)
                shown.animateTo(1f, tween(OPEN_FADE_MILLIS, easing = FastOutSlowInEasing))
            }
        }
        val pulling by remember { derivedStateOf { offset.value < 0f } }
        Box(
            Modifier
                .fillMaxSize()
                .padding(top = padding.calculateTopPadding())
                // A swipe toward the side away from the drawer pulls a new conversation in; a
                // swipe the other way is left alone for the drawer.
                .pointerInput(Unit) {
                    awaitEachGesture {
                        val width = size.width.toFloat()
                        val down = awaitFirstDown(requireUnconsumed = false)
                        var total = 0f
                        val started = awaitHorizontalTouchSlopOrCancellation(down.id) { change, over ->
                            if (over < 0) {
                                change.consume()
                                total = over
                            }
                        }
                        if (started == null || total >= 0) return@awaitEachGesture
                        // False when another gesture took the pointer: then the swipe did not finish.
                        val finished = horizontalDrag(started.id) { change ->
                            total += change.positionChange().x
                            change.consume()
                            scope.launch { offset.snapTo(total.coerceIn(-width, 0f)) }
                        }
                        scope.launch {
                            if (finished && total < -threshold) {
                                offset.animateTo(-width, tween(NEW_CHAT_SLIDE_MILLIS, easing = FastOutSlowInEasing))
                                // The new conversation is where the swipe left it; the offset resets once it shows.
                                slid = true
                                viewModel.newChat()
                            } else {
                                offset.animateTo(0f)
                            }
                        }
                    }
                },
        ) {
            val items = remember(state.timeline) { state.timeline.items() }
            Box(
                Modifier
                    .fillMaxSize()
                    .keyboardPadding(keyboard)
                    .graphicsLayer {
                        translationX = offset.value
                        alpha = shown.value
                    },
            ) {
                if (items.isEmpty() && !state.loading) {
                    EmptyChat(Modifier.padding(bottom = inputSpace))
                } else {
                    Conversation(items, state, viewModel, openDiff, inputSpace)
                }
            }
            if (pulling) {
                Box(
                    Modifier
                        .fillMaxSize()
                        .keyboardPadding(keyboard)
                        .graphicsLayer { translationX = size.width + offset.value },
                ) { EmptyChat(Modifier.padding(bottom = inputSpace)) }
            }
            // The conversation fades out under the input instead of running into its edge.
            val fade = MaterialTheme.colorScheme.background
            val solid = INPUT_FADE.value / (inputSpace.value + INPUT_FADE.value)
            Box(
                Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .keyboardPadding(keyboard)
                    .height(inputSpace + INPUT_FADE)
                    .background(Brush.verticalGradient(0f to fade.copy(alpha = 0f), solid to fade.copy(alpha = 0.9f), 1f to fade)),
            )
            Column(
                Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .keyboardPadding(keyboard)
                    .onSizeChanged { inputHeight = it.height }
                    .navigationBarsPadding(),
            ) {
                key(state.view) { InputArea(state, viewModel, openSettings) }
            }
        }
    }
    val session = state.session
    if (renaming && session != null) {
        RenameDialog(session.title, close = { renaming = false }) { viewModel.rename(session.id, it) }
    }
}

@Composable
private fun Conversation(
    items: List<ChatItem>,
    state: ChatState,
    viewModel: ChatViewModel,
    openDiff: (List<Long>) -> Unit,
    inputSpace: Dp,
) {
    val list = rememberLazyListState()
    // The list runs bottom-up, so new content stays in view while the reader is at the end.
    val reversed = remember(items) { items.asReversed() }
    // The reply that closes each turn carries the reply actions.
    val turnEnds = remember(items) {
        items.indices.filter { index ->
            val item = items[index]
            item is ChatItem.Reply && !item.live &&
                items.getOrNull(index + 1).let { next -> next == null || next is ChatItem.User || next is ChatItem.Ended || next is ChatItem.Summary }
        }.map { items[it].key }.toSet()
    }
    // Read before the new items are laid out: a reader at the end follows new content, which the
    // list would otherwise keep below by anchoring on the item that was in view.
    // A reader who is scrolling is left alone: the request would cancel their scroll.
    val follow = remember(items) {
        !list.isScrollInProgress && list.firstVisibleItemIndex == 0 && list.firstVisibleItemScrollOffset < FOLLOW_SLACK_PX
    }
    LaunchedEffect(items) { if (follow) list.requestScrollToItem(0) }
    val away by remember { derivedStateOf { list.firstVisibleItemIndex > 0 } }
    val activity = activityLabel(state)
    val scope = rememberCoroutineScope()
    LaunchedEffect(list, state.more) {
        snapshotFlow { list.layoutInfo.visibleItemsInfo.lastOrNull()?.index }
            .collect { last -> if (last != null && last >= reversed.size - 3) viewModel.loadOlder() }
    }
    Box(Modifier.fillMaxSize()) {
        LazyColumn(
            state = list,
            reverseLayout = true,
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = inputSpace + 12.dp),
            // Content shorter than the screen starts at the top: a new conversation's first message
            // stays up there and its reply unfolds below it.
            verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.Top),
        ) {
            // What the run is doing sits under the newest message.
            activity?.let { label -> item(key = "activity") { ActivityRow(label) } }
            items(reversed, key = { it.key }) { item ->
                ChatItemView(item, state.running, viewModel, openDiff, endsTurn = item.key in turnEnds)
            }
        }
        // Away from the newest message, one tap brings it back (and following resumes).
        AnimatedVisibility(
            visible = away,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = inputSpace + 8.dp),
        ) {
            SmallFloatingActionButton(
                onClick = { scope.launch { list.animateScrollToItem(0) } },
                containerColor = MaterialTheme.colorScheme.surfaceContainerHighest,
            ) { Icon(Icons.Filled.ArrowDownward, stringResource(R.string.chat_to_latest)) }
        }
    }
}

@Composable
private fun EmptyChat(modifier: Modifier) {
    Column(
        modifier.fillMaxSize(),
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

/**
 * What the run is doing, said under the newest message only when nothing there shows it: a reply
 * or thinking that streams, or a tool call that spins, says it already.
 */
@Composable
private fun activityLabel(state: ChatState): String? {
    val timeline = state.timeline
    val streaming = timeline.streaming
    val retry = timeline.retry
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    if (retry != null) {
        LaunchedEffect(retry) {
            while (true) {
                now = System.currentTimeMillis()
                delay(RETRY_TICK_MILLIS)
            }
        }
    }
    val writing = streaming?.tools?.lastOrNull()
    return when {
        retry != null -> stringResource(
            R.string.chat_retrying,
            causeText(retry.cause),
            ((retry.atMillis - now + 999) / 1000).coerceAtLeast(0),
            retry.attempt,
        )
        state.sending && !state.running -> stringResource(R.string.chat_sending)
        state.session?.state == "queued" -> stringResource(R.string.chat_queued)
        !state.running -> null
        writing != null -> stringResource(R.string.chat_running_tool, writing)
        streaming != null && (streaming.text.isNotEmpty() || streaming.thinking.isNotEmpty()) -> null
        timeline.activeTool() != null -> null
        else -> stringResource(R.string.chat_waiting_model)
    }
}

@Composable
private fun ActivityRow(label: String) {
    val pulse = rememberInfiniteTransition(label = "activity")
    val dot by pulse.animateFloat(
        initialValue = 0.3f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(tween(ACTIVITY_PULSE_MILLIS), RepeatMode.Reverse),
        label = "dot",
    )
    Row(
        Modifier
            .padding(vertical = 4.dp)
            // Read out as it changes, without taking the reader's place.
            .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(Icons.Filled.Circle, null, Modifier.size(8.dp).graphicsLayer { alpha = dot }, tint = MaterialTheme.colorScheme.primary)
        Spacer(Modifier.width(8.dp))
        Text(label, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
private fun InputArea(state: ChatState, viewModel: ChatViewModel, openSettings: () -> Unit) {
    // The input belongs to one conversation (the caller keys it by `view`): leaving keeps the
    // draft for that conversation, coming back restores it.
    val conversation by rememberUpdatedState(state.sessionId)
    val saved = remember { viewModel.takeInputDraft(state.sessionId) }
    val input = rememberTextFieldState(saved.text)
    val text = input.text
    var expanded by rememberSaveable { mutableStateOf(saved.text.isNotEmpty()) }
    var sheet by remember { mutableStateOf<String?>(null) }
    val files = remember { mutableStateListOf<PendingAttachment>().apply { addAll(saved.files) } }
    val editing = state.editing
    val editingNow by rememberUpdatedState(editing)
    // What the input held before an edit took it over, given back when the edit ends.
    var beforeEdit by remember { mutableStateOf("") }
    DisposableEffect(Unit) {
        onDispose {
            val kept = if (editingNow != null) beforeEdit else input.text.toString()
            viewModel.keepInputDraft(conversation, InputDraft(kept, files.toList()))
        }
    }
    LaunchedEffect(editing?.seq) {
        if (editing != null) {
            beforeEdit = input.text.toString()
            input.setTextAndPlaceCursorAtEnd(editing.text)
            expanded = true
        }
    }
    val pickImage = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
        uri?.let { files += viewModel.describe(it, image = true) }
    }
    val focus = remember { FocusRequester() }
    var focused by remember { mutableStateOf(false) }
    // The keyboard put away by the system (back, a swipe) takes the focus with it, so an empty
    // input goes back to rest.
    val focusManager = LocalFocusManager.current
    val imeVisible = WindowInsets.isImeVisible
    var imeShown by remember { mutableStateOf(imeVisible) }
    LaunchedEffect(imeVisible) {
        if (imeShown && !imeVisible && focused) focusManager.clearFocus()
        imeShown = imeVisible
    }
    if (!state.hasModel && state.loaded) {
        InputBox(Modifier.clickable(onClick = openSettings)) {
            Text(
                stringResource(R.string.chat_no_model),
                color = MaterialTheme.colorScheme.primary,
                modifier = Modifier.padding(horizontal = 20.dp, vertical = 16.dp),
            )
        }
        return
    }
    val waiting = state.session?.state == "waiting"
    val placeholder = state.modelRef?.substringAfter('/')?.let { stringResource(R.string.chat_placeholder, it) }
        ?: stringResource(R.string.chat_tap_to_send)
    val noModel = stringResource(R.string.chat_no_model)
    val endEdit = {
        viewModel.cancelEdit()
        input.setTextAndPlaceCursorAtEnd(beforeEdit)
    }
    // Attachments go with a new message only, never with an answer, an interjection or an edit.
    val attach: @Composable (Boolean) -> Unit = { floating ->
        AttachButton(
            floating = floating,
            enabled = !waiting && !state.running && editing == null,
            vision = state.model?.vision == true,
            pickImage = { pickImage.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)) },
            pickFile = { sheet = "files" },
        )
    }
    val open = expanded || text.isNotEmpty() || files.isNotEmpty() || editing != null
    val canSend = (text.isNotBlank() || (files.isNotEmpty() && editing == null)) && !state.sending
    val submit = {
        val message = text.toString().trim()
        when {
            !canSend -> Unit
            // An edit replaces its message once the daemon takes it; a refusal keeps it here.
            editing != null -> viewModel.edit(editing.seq, message) { taken -> if (taken) endEdit() }
            // The answer leaves the input only once the daemon takes it.
            waiting -> viewModel.answer(message, state.timeline.openQuestion()) { taken ->
                if (taken && input.text.toString().trim() == message) input.clearText()
            }
            else -> {
                val sent = files.toList()
                // Only what was sent is cleared: text typed or files added meanwhile stay.
                viewModel.send(message, sent) {
                    if (input.text.toString().trim() == message) input.clearText()
                    files.removeAll(sent)
                }
            }
        }
    }
    Column(Modifier.fillMaxWidth()) {
        if (editing != null) EditBanner(editing, cancel = endEdit)
        Row(
            Modifier.padding(horizontal = 12.dp, vertical = 8.dp).fillMaxWidth(),
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            InputBox(Modifier.weight(1f), inset = false) {
                // One motion: the one-line bubble grows into the editor while its content crossfades.
                AnimatedContent(
                    targetState = open,
                    transitionSpec = {
                        fadeIn(tween(INPUT_MORPH_MILLIS / 2, delayMillis = INPUT_MORPH_MILLIS / 3)) togetherWith
                            fadeOut(tween(INPUT_MORPH_MILLIS / 3)) using
                            SizeTransform(clip = true) { _, _ -> tween(INPUT_MORPH_MILLIS, easing = FastOutSlowInEasing) }
                    },
                    label = "input",
                ) { opened ->
                    if (!opened) {
                        Text(
                            placeholder,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable { expanded = true }
                                .padding(horizontal = 18.dp, vertical = 12.dp),
                        )
                        return@AnimatedContent
                    }
                    LaunchedEffect(Unit) { if (expanded) focus.requestFocus() }
                    Column(Modifier.padding(start = 16.dp, end = 8.dp, top = 12.dp, bottom = 8.dp)) {
                        if (files.isNotEmpty()) {
                            // Many attachments scroll in a short strip: the text and the send controls keep their room.
                            FlowRow(
                                Modifier.heightIn(max = ATTACHMENTS_MAX_HEIGHT).verticalScroll(rememberScrollState()),
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                files.forEach { file ->
                                    Pill(
                                        label = file.name,
                                        leading = if (file.image) Icons.Outlined.Image else Icons.Outlined.AttachFile,
                                        trailing = Icons.Outlined.Close,
                                        trailingDescription = stringResource(R.string.chat_remove_attachment),
                                        onClick = { files.remove(file) },
                                    )
                                }
                            }
                        }
                        Box {
                            if (text.isEmpty()) {
                                Text(placeholder, color = MaterialTheme.colorScheme.onSurfaceVariant)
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
                                        if (focused && !it.isFocused && text.isEmpty() && files.isEmpty() && sheet == null && editingNow == null) {
                                            expanded = false
                                        }
                                        focused = it.isFocused
                                    },
                            )
                        }
                        Row(
                            Modifier.padding(top = 8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            attach(false)
                            Pill(
                                label = stringResource(R.string.chat_thinking_switch),
                                leading = Icons.Outlined.Lightbulb,
                                selected = state.thinking && state.canThink,
                                role = Role.Switch,
                                // A switch applies from the next turn; a waiting turn is not over yet.
                                enabled = state.canThink && !waiting,
                                onClick = { viewModel.setThinking(!state.thinking) },
                            )
                            // The model choice takes what the row leaves, so the send button stays at the end.
                            Box(Modifier.weight(1f)) {
                                Pill(
                                    label = listOfNotNull(
                                        state.agentName.takeIf { it != ChatState.DEFAULT_AGENT },
                                        state.modelRef?.substringAfter('/'),
                                    ).joinToString(" · ").ifEmpty { stringResource(R.string.chat_model) },
                                    trailing = Icons.Outlined.ExpandMore,
                                    enabled = !waiting,
                                    // With no model to choose, a sheet would open empty: say why instead.
                                    onClick = { if (state.hasModel) sheet = "model" else viewModel.notice(noModel) },
                                )
                            }
                            if (state.running && text.isBlank() && files.isEmpty() && editing == null) {
                                RoundButton(Icons.Filled.Stop, stringResource(R.string.chat_stop), filled = true, onClick = viewModel::stop)
                            } else {
                                RoundButton(
                                    Icons.Filled.ArrowUpward,
                                    stringResource(if (state.running && editing == null) R.string.chat_interject else R.string.chat_send),
                                    enabled = canSend,
                                    filled = true,
                                    onClick = submit,
                                )
                            }
                        }
                    }
                }
            }
            // At rest the plus floats beside the bubble; during a run its place stops the run.
            AnimatedVisibility(visible = !open, enter = fadeIn() + expandHorizontally(), exit = fadeOut() + shrinkHorizontally()) {
                if (state.running) {
                    RoundButton(Icons.Filled.Stop, stringResource(R.string.chat_stop), filled = true, floating = true, onClick = viewModel::stop)
                } else {
                    attach(true)
                }
            }
        }
    }
    if (sheet == "files") {
        FilePicker(viewModel, close = { sheet = null }) { paths ->
            paths.filter { path -> files.none { it.path == path } }.forEach { path ->
                files += PendingAttachment(uri = null, name = path.substringAfterLast('/'), image = false, path = path)
            }
            expanded = true
        }
    }
    if (sheet == "model") {
        // A pick slides the sheet away as a swipe does, then removes it.
        val sheetState = rememberModalBottomSheetState()
        val sheetScope = rememberCoroutineScope()
        ModalBottomSheet(onDismissRequest = { sheet = null }, sheetState = sheetState) {
            LazyColumn(Modifier.navigationBarsPadding()) {
                if (state.agents.size > 1) {
                    item { SheetHeader(stringResource(R.string.chat_agent)) }
                    item {
                        FlowRow(
                            Modifier.padding(horizontal = 16.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            state.agents.forEach { agent ->
                                Pill(
                                    label = agent.name,
                                    selected = agent.name == state.agentName,
                                    role = Role.RadioButton,
                                    onClick = { viewModel.chooseAgent(agent.name) },
                                )
                            }
                        }
                    }
                    item { SheetHeader(stringResource(R.string.chat_model)) }
                }
                state.providers.forEach { provider ->
                    items(provider.models, key = { "${provider.name}/${it.name}" }) { model ->
                        val reference = "${provider.name}/${model.name}"
                        ListItem(
                            headlineContent = { Text(model.name) },
                            supportingContent = { Text(provider.name) },
                            trailingContent = { if (reference == state.modelRef) Icon(Icons.Outlined.Check, null) },
                            modifier = Modifier.clickable {
                                viewModel.chooseModel(reference)
                                sheetScope.launch { sheetState.hide() }.invokeOnCompletion { sheet = null }
                            },
                        )
                    }
                }
            }
        }
    }
}

/** The message being edited, above the input that holds it, with what else the edit replaces. */
@Composable
private fun EditBanner(editing: Editing, cancel: () -> Unit) {
    Row(Modifier.padding(start = 24.dp, end = 12.dp).fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.Outlined.Edit, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.primary)
        Spacer(Modifier.width(8.dp))
        Column(Modifier.weight(1f)) {
            Text(stringResource(R.string.chat_editing), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary)
            Text(
                if (editing.later > 0) {
                    pluralStringResource(R.plurals.chat_edit_removes, editing.later, editing.later)
                } else {
                    stringResource(R.string.chat_edit_replaces)
                },
                style = MaterialTheme.typography.bodySmall,
                color = if (editing.later > 0) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        IconButton(onClick = cancel) { Icon(Icons.Outlined.Close, stringResource(R.string.chat_edit_cancel)) }
    }
}

@Composable
private fun SheetHeader(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.labelLarge,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 8.dp),
    )
}

/**
 * The plus and its menu. The menu takes no focus, so opening it leaves the text field focused and
 * the keyboard where it is.
 */
@Composable
private fun AttachButton(floating: Boolean, enabled: Boolean, vision: Boolean, pickImage: () -> Unit, pickFile: () -> Unit) {
    var open by remember { mutableStateOf(false) }
    // The menu does not take focus (the keyboard stays), so it gets no back press of its own:
    // the page's handler closes it first.
    BackHandler(enabled = open) { open = false }
    Box {
        RoundButton(
            Icons.Outlined.Add,
            stringResource(R.string.chat_attach),
            enabled = enabled,
            // Beside the collapsed bubble it floats over the conversation, so it is opaque like the bubble.
            floating = floating,
            onClick = { open = true },
        )
        DropdownMenu(
            expanded = open,
            onDismissRequest = { open = false },
            properties = PopupProperties(focusable = false),
        ) {
            DropdownMenuItem(
                text = { Text(stringResource(R.string.chat_attach_image)) },
                leadingIcon = { Icon(Icons.Outlined.Image, null) },
                // A model that cannot see images gets no image option (ui.md §2.2).
                enabled = vision,
                onClick = {
                    open = false
                    pickImage()
                },
            )
            DropdownMenuItem(
                text = { Text(stringResource(R.string.chat_attach_file)) },
                leadingIcon = { Icon(Icons.Outlined.AttachFile, null) },
                onClick = {
                    open = false
                    pickFile()
                },
            )
        }
    }
}

private val ATTACHMENTS_MAX_HEIGHT = 96.dp
/** How far above the input the conversation starts to fade out under it. */
private val INPUT_FADE = 32.dp
private const val INPUT_MORPH_MILLIS = 240
private const val OPEN_FADE_MILLIS = 220
private const val NEW_CHAT_SLIDE_MILLIS = 220
private const val ACTIVITY_PULSE_MILLIS = 700
/** A keyboard height change larger than this in one step came without the system's animation. */
private const val KEYBOARD_JUMP_PX = 160f
private const val KEYBOARD_EASE_MILLIS = 220

/**
 * The keyboard's room above the navigation bar. The system's keyboard animation is followed in
 * the layout pass, frame by frame; a keyboard that appears at once and reports its height
 * afterwards (some third-party keyboards do) is eased in by [eased] instead of jumping.
 */
@Stable
private class KeyboardInset(
    val ime: WindowInsets,
    val navigation: WindowInsets,
    val eased: Animatable<Float, AnimationVector1D>,
) {
    fun bottom(density: Density): Int {
        val raw = (ime.getBottom(density) - navigation.getBottom(density)).coerceAtLeast(0)
        val easing = eased.isRunning || abs(raw - eased.value) > KEYBOARD_JUMP_PX
        return if (easing) eased.value.roundToInt() else raw
    }
}

@Composable
private fun rememberKeyboardInset(): KeyboardInset {
    val density = LocalDensity.current
    val ime = WindowInsets.ime
    val navigation = WindowInsets.navigationBars
    val target = (ime.getBottom(density) - navigation.getBottom(density)).coerceAtLeast(0).toFloat()
    val eased = remember { Animatable(target) }
    LaunchedEffect(target) {
        if (abs(target - eased.value) > KEYBOARD_JUMP_PX) {
            eased.animateTo(target, tween(KEYBOARD_EASE_MILLIS, easing = FastOutSlowInEasing))
        } else {
            eased.snapTo(target)
        }
    }
    return remember(ime, navigation) { KeyboardInset(ime, navigation, eased) }
}

private fun Modifier.keyboardPadding(inset: KeyboardInset): Modifier = layout { measurable, constraints ->
    val bottom = inset.bottom(this)
    val placeable = measurable.measure(constraints.offset(vertical = -bottom))
    layout(placeable.width, placeable.height + bottom) { placeable.place(0, 0) }
}

/** The input's frame: a rounded box with a hairline edge, nothing drawn outside its shape. */
@Composable
private fun InputBox(modifier: Modifier = Modifier, inset: Boolean = true, content: @Composable () -> Unit) {
    val shape = RoundedCornerShape(26.dp)
    Box(
        (if (inset) Modifier.padding(horizontal = 12.dp, vertical = 8.dp).fillMaxWidth() else Modifier)
            .clip(shape)
            .background(MaterialTheme.colorScheme.surfaceContainerHigh)
            .border(1.dp, MaterialTheme.colorScheme.outlineVariant, shape)
            .then(modifier),
    ) { content() }
}

/** A capsule in the input: on in the theme colour when [selected], a menu or chip otherwise. */
@Composable
private fun Pill(
    label: String,
    modifier: Modifier = Modifier,
    selected: Boolean = false,
    enabled: Boolean = true,
    leading: ImageVector? = null,
    trailing: ImageVector? = null,
    trailingDescription: String? = null,
    /** A switch (the thinking pill) or one choice of several: read out with its state. */
    role: Role? = null,
    onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(50)
    val colors = MaterialTheme.colorScheme
    val content = when {
        !enabled -> colors.onSurfaceVariant.copy(alpha = 0.38f)
        selected -> colors.onPrimaryContainer
        else -> colors.onSurfaceVariant
    }
    Row(
        modifier
            .clip(shape)
            // Inside the input bubble a capsule takes a tone of its own, never the bubble's.
            .background(if (selected) colors.primaryContainer else colors.surfaceContainerHighest)
            .border(1.dp, if (selected) colors.primary else colors.outlineVariant, shape)
            .then(
                when (role) {
                    Role.Switch -> Modifier.toggleable(value = selected, enabled = enabled, role = role) { onClick() }
                    Role.RadioButton -> Modifier.selectable(selected = selected, enabled = enabled, role = role, onClick = onClick)
                    else -> Modifier.clickable(enabled = enabled, onClick = onClick)
                },
            )
            .padding(horizontal = 12.dp, vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        leading?.let { Icon(it, null, Modifier.size(16.dp).padding(end = 2.dp), tint = content) }
        Text(
            label,
            style = MaterialTheme.typography.labelLarge,
            color = content,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false).widthIn(max = 200.dp),
        )
        trailing?.let { Icon(it, trailingDescription, Modifier.padding(start = 2.dp).size(16.dp), tint = content) }
    }
}

/** A round icon button: [filled] for send and stop, outlined for the rest. */
@Composable
private fun RoundButton(
    icon: ImageVector,
    description: String,
    enabled: Boolean = true,
    filled: Boolean = false,
    floating: Boolean = false,
    onClick: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val background = when {
        filled && enabled -> colors.primary
        filled -> colors.surfaceContainerHighest
        floating -> colors.surfaceContainerHigh
        // Inside the input bubble a button takes a tone of its own, never the bubble's.
        else -> colors.surfaceContainerHighest
    }
    val tint = when {
        filled && enabled -> colors.onPrimary
        enabled -> colors.onSurface
        else -> colors.onSurfaceVariant.copy(alpha = 0.38f)
    }
    Box(
        Modifier
            .size(if (floating) 48.dp else 36.dp)
            .clip(CircleShape)
            .background(background)
            .then(if (filled) Modifier else Modifier.border(1.dp, colors.outlineVariant, CircleShape))
            .clickable(enabled = enabled, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) { Icon(icon, description, Modifier.size(20.dp), tint = tint) }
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
                            // A running turn or an open question is not summarized (the daemon refuses too).
                            DropdownMenuItem(
                                text = { Text(stringResource(R.string.chat_compact)) },
                                enabled = session.state == "idle",
                                onClick = {
                                    menuFor = null
                                    compact(session.id)
                                },
                            )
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
                Modifier.padding(16.dp),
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
    // The badge's meaning is read out with the row, not only shown as a colour.
    val (icon, tint, meaning) = when {
        session.state == "running" -> Triple(Icons.Filled.Circle, MaterialTheme.colorScheme.primary, R.string.session_running)
        session.state == "queued" -> Triple(Icons.Filled.Circle, MaterialTheme.colorScheme.primary, R.string.session_queued)
        session.state == "waiting" -> Triple(Icons.Filled.Contrast, WaitingColor, R.string.session_waiting)
        session.automated -> Triple(Icons.Outlined.Schedule, MaterialTheme.colorScheme.onSurfaceVariant, R.string.session_automated)
        else -> return
    }
    Icon(icon, stringResource(meaning), Modifier.size(if (icon == Icons.Filled.Circle) 10.dp else 16.dp), tint = tint)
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

