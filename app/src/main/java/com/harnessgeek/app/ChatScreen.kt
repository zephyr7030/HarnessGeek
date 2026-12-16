package com.harnessgeek.app

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.gestures.verticalDrag
import androidx.compose.foundation.layout.statusBars
import androidx.compose.ui.semantics.dismiss
import androidx.compose.ui.semantics.hideFromAccessibility
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.selected
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalView
import androidx.compose.foundation.layout.imePadding
import android.provider.Settings
import android.database.ContentObserver
import android.os.Handler
import android.os.Looper
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imeAnimationTarget
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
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
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.material3.Badge
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ButtonDefaults
import androidx.compose.ui.unit.Density
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.runtime.Stable
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.foundation.gestures.horizontalDrag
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
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material.icons.outlined.Compress
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.ui.draw.drawBehind
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.ui.window.PopupProperties
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.offset
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.draw.clipToBounds
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.roundToInt
import androidx.compose.runtime.mutableLongStateOf
import kotlinx.coroutines.delay
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowUpward
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.AddComment
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material.icons.outlined.Menu
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.VerticalDivider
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
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.temporal.ChronoUnit
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/** The backend state the drawer shows (architecture.md §6). */
enum class BackendStatus { Normal, Starting, NotRunning, Faulty, Updated }

/** Wide windows keep the drawer open beside the conversation (ui.md §1). */
private val PERMANENT_DRAWER_WIDTH = 840.dp

/** How far a swipe away from the drawer goes before it brings a new conversation in. */
private val NEW_CHAT_SWIPE = 120.dp

/** Whether the theme is dark, read from its surface: colours that carry meaning need a variant per theme. */
@Composable
@ReadOnlyComposable
internal fun darkTheme(): Boolean = MaterialTheme.colorScheme.surface.luminance() < 0.5f

/**
 * True while the user has animations off ("Remove animations"): endless motion then stands still.
 * Followed as it changes, since turning it on or off does not recreate the activity.
 */
@Composable
internal fun animationsOff(): Boolean {
    val resolver = LocalContext.current.contentResolver
    val read = { Settings.Global.getFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f }
    var off by remember(resolver) { mutableStateOf(read()) }
    DisposableEffect(resolver) {
        val observer = object : ContentObserver(Handler(Looper.getMainLooper())) {
            override fun onChange(selfChange: Boolean) {
                off = read()
            }
        }
        resolver.registerContentObserver(Settings.Global.getUriFor(Settings.Global.ANIMATOR_DURATION_SCALE), false, observer)
        // A change while unobserved is read again here.
        off = read()
        onDispose { resolver.unregisterContentObserver(observer) }
    }
    return off
}

/** Status dot colours against the drawer surface (ui.md §3; >= 3:1 contrast in light & dark). */
private val RunningColor: Color @Composable @ReadOnlyComposable get() = if (darkTheme()) Color(0xFF60A5FA) else Color(0xFF1D4ED8)
private val WaitingColor: Color @Composable @ReadOnlyComposable get() = if (darkTheme()) Color(0xFFFBBF24) else Color(0xFFD97706)
private val FailedColor: Color @Composable @ReadOnlyComposable get() = if (darkTheme()) Color(0xFFF87171) else Color(0xFFDC2626)
private val CompletedColor: Color @Composable @ReadOnlyComposable get() = if (darkTheme()) Color(0xFF4ADE80) else Color(0xFF16A34A)

/** The message for each reason a model is missing: the one place these strings are chosen. */
@Composable
fun noModelTexts(): (NoModelReason) -> String {
    val noProvider = stringResource(R.string.chat_no_model)
    val noModels = stringResource(R.string.chat_no_models)
    val limitsMissing = stringResource(R.string.chat_models_incomplete)
    return { reason ->
        when (reason) {
            NoModelReason.NoProvider -> noProvider
            NoModelReason.NoModels -> noModels
            NoModelReason.LimitsMissing -> limitsMissing
        }
    }
}

@Composable
fun ChatRoute(
    viewModel: ChatViewModel,
    updatePending: Boolean,
    openSettings: () -> Unit,
    openProviders: () -> Unit,
    openDiff: (String, List<Long>) -> Unit,
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val alreadyNew = stringResource(R.string.chat_already_new)
    val compactStarted = stringResource(R.string.chat_compact_started)
    val compactDone = stringResource(R.string.chat_compact_done)
    val snackbar = remember { SnackbarHostState() }
    var modelSheet by remember(state.conversationKey) { mutableStateOf(false) }
    LaunchedEffect(viewModel) { viewModel.messages.collect { snackbar.showSnackbar(it) } }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val wide = maxWidth >= PERMANENT_DRAWER_WIDTH
        val scope = rememberCoroutineScope()
        val drawerState = remember(scope) { ChatDrawerState(scope) }
        val drawerWidth = minOf(maxWidth, 320.dp)
        val density = LocalDensity.current
        // Kept here so the list position survives moving between the side panel and the drawer.
        val drawerList = rememberLazyListState()
        var automatedExpanded by rememberSaveable { mutableStateOf(false) }
        LaunchedEffect(state.view, modelSheet) { drawerState.cancelPageSwipe() }
        LaunchedEffect(wide) {
            if (wide) drawerState.snapClosed() else drawerState.cancelPageSwipe()
        }
        val drawer: @Composable () -> Unit = {
            Drawer(
                sessions = state.sessions,
                currentId = state.sessionId,
                // A closed drawer stays composed so a swipe shows it at once, but runs no motion.
                visible = wide || drawerState.showing,
                list = drawerList,
                automatedExpanded = automatedExpanded,
                toggleAutomated = { automatedExpanded = !automatedExpanded },
                open = { id ->
                    viewModel.open(id)
                    drawerState.settle(false)
                },
                newChat = {
                    scope.launch {
                        drawerState.settle(false).join()
                        viewModel.newChat(alreadyNew)
                    }
                },
                rename = viewModel::rename,
                compact = { id -> viewModel.compact(id, compactStarted, compactDone) },
                delete = viewModel::delete,
                updatePending = updatePending,
                openSettings = openSettings,
            )
        }
        val page: @Composable () -> Unit = {
            ChatPage(
                state = state,
                viewModel = viewModel,
                snackbar = snackbar,
                modelSheet = modelSheet,
                setModelSheet = { modelSheet = it },
                openMenu = if (wide) null else ({ drawerState.settle(true) }),
                onDrawerSwipe = { swipe ->
                    if (!wide) with(density) {
                        drawerState.swipeFromPage(swipe, drawerWidth.toPx(), ChatDrawerSwipeThreshold.toPx(), Motion.FlingVelocity.toPx())
                    }
                },
                openProviders = openProviders,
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
            ChatDrawerHost(drawerState, drawerWidth, drawer, page)
        }
    }
}

@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun ChatPage(
    state: ChatState,
    viewModel: ChatViewModel,
    snackbar: SnackbarHostState,
    modelSheet: Boolean,
    setModelSheet: (Boolean) -> Unit,
    openMenu: (() -> Unit)?,
    onDrawerSwipe: (ChatSwipe) -> Unit,
    openProviders: () -> Unit,
    openDiff: (String, List<Long>) -> Unit,
) {
    var renaming by remember(state.conversationKey) { mutableStateOf(false) }
    var naming by remember(state.conversationKey) { mutableStateOf(false) }
    var answerFocus by remember(state.conversationKey) { mutableIntStateOf(0) }
    var consumedFocusTick by rememberSaveable { mutableIntStateOf(0) }
    var webRenderError by remember { mutableStateOf<String?>(null) }
    var webReloadAction by remember { mutableStateOf<() -> Unit>({}) }
    val untitled = stringResource(R.string.chat_untitled)
    val context = LocalContext.current
    val shareTitle = stringResource(R.string.chat_export)
    val keyboard = rememberKeyboardLift()
    // Clear any posted session notification once the user views that conversation in foreground
    // so setOnlyAlertOnce(true) will not silence subsequent alerts from the same conversation.
    LaunchedEffect(state.sessionId) {
        state.sessionId?.let { SessionNotifications.cancel(context, it) }
    }
    LaunchedEffect(viewModel) {
        viewModel.effects.collect { effect ->
            when (effect) {
                is ChatEffect.Copy -> {
                    val clipboard = context.getSystemService(ClipboardManager::class.java)
                    clipboard?.setPrimaryClip(ClipData.newPlainText(null, effect.text))
                }
                is ChatEffect.OpenLink -> {
                    runCatching { Uri.parse(effect.url) }.getOrNull()?.let { openExternalUri(context, it) }
                }
                is ChatEffect.ExportMarkdown -> {
                    val send = Intent(Intent.ACTION_SEND)
                        .setType("text/markdown")
                        .putExtra(Intent.EXTRA_TEXT, effect.markdown)
                    runCatching {
                        context.startActivity(Intent.createChooser(send, shareTitle))
                    }.onFailure { failure ->
                        viewModel.notice(failureText(failure))
                    }
                }
                is ChatEffect.OpenDiff -> state.sessionId?.let { openDiff(it, effect.seqs) }
                is ChatEffect.AnswerOther -> answerFocus++
            }
        }
    }
    var inputBandPx by remember { mutableIntStateOf(0) }
    Box(Modifier.fillMaxSize()) {
    Scaffold(
        modifier = Modifier.semantics { if (modelSheet) hideFromAccessibility() },
        topBar = {
            TopAppBar(
                expandedHeight = if (renaming) 80.dp else 64.dp,
                navigationIcon = {
                    if (openMenu != null) {
                        IconButton(onClick = openMenu) { Icon(Icons.Outlined.Menu, stringResource(R.string.chat_history)) }
                    }
                },
                title = {
                    val session = state.session
                    if (renaming && session != null) {
                        InlineEditor(
                            stringResource(R.string.chat_rename),
                            session.title,
                            cancel = { renaming = false },
                            save = { title ->
                                naming = true
                                viewModel.rename(session.id, title.trim()) { saved ->
                                    naming = false
                                    if (saved) renaming = false
                                }
                            },
                            enabled = !naming,
                        )
                    } else {
                        Column(Modifier.clickable(enabled = session != null, onClickLabel = stringResource(R.string.chat_rename), role = Role.Button) { renaming = true }) {
                            Text(
                                session?.title?.ifEmpty { null } ?: untitled,
                                style = MaterialTheme.typography.titleMedium,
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
                    }
                },
            )
        },
    ) { padding ->
        // The conversation sits on the input and moves as one piece with it: up with the keyboard,
        // and up as the input opens past its rest height. Both move it in the same frame as the
        // input, without a new layout; the WebView keeps a fixed viewport. The page keeps the
        // input's rest height as its bottom and learns the top these moves hide.
        val growth = remember { InputGrowth() }
        var inputRest by remember { mutableIntStateOf(0) }
        var inputHiddenTop by remember { mutableIntStateOf(0) }
        val density = LocalDensity.current
        val navBars = WindowInsets.navigationBars
        val inputSpace = with(density) { inputRest.toDp() }
        val readWebBottomInsetCssPx = { inputRest / density.density }
        val readWebTopInsetCssPx = { (keyboard.hiddenTop + inputHiddenTop) / density.density }
        // How far a swipe has pulled the conversation aside; the new one follows it in.
        var offset by remember { mutableFloatStateOf(0f) }
        var pageWidth by remember { mutableIntStateOf(0) }
        var settlingSwipe by remember { mutableStateOf<Job?>(null) }
        val scope = rememberCoroutineScope()
        val threshold = with(LocalDensity.current) { NEW_CHAT_SWIPE.toPx() }
        val fling = with(LocalDensity.current) { Motion.FlingVelocity.toPx() }
        // A conversation opened from the drawer fades in; initial composition and swiped-in chats stay opaque.
        val shown = remember { Animatable(1f) }
        var lastConversationKey by remember { mutableIntStateOf(state.conversationKey) }
        var slid by remember { mutableStateOf(false) }
        LaunchedEffect(state.view, modelSheet) {
            settlingSwipe?.cancel()
            offset = 0f
        }
        LaunchedEffect(state.conversationKey) {
            val changed = state.conversationKey != lastConversationKey
            lastConversationKey = state.conversationKey
            settlingSwipe?.cancel()
            offset = 0f
            if (slid) {
                slid = false
            } else if (changed) {
                shown.snapTo(0f)
                shown.animateTo(1f, Motion.enter(Motion.MEDIUM))
            }
        }
        val alreadyNew = stringResource(R.string.chat_already_new)
        val pulling by remember { derivedStateOf { offset < 0f } }
        val handleSwipe by rememberUpdatedState<(ChatSwipe) -> Unit>(swipe@{ swipe ->
            if (modelSheet || pageWidth <= 0) return@swipe
            if (swipe.direction == ChatSwipeDirection.Right) {
                onDrawerSwipe(swipe)
                return@swipe
            }
            settlingSwipe?.cancel()
            val width = pageWidth.toFloat()
            val limit = if (state.emptyNewChat) threshold / 4 else width
            if (swipe.phase != ChatSwipePhase.Cancel) offset = -swipe.distance.coerceAtMost(limit)
            if (swipe.phase != ChatSwipePhase.Drag) {
                settlingSwipe = scope.launch {
                    val changed = swipe.phase == ChatSwipePhase.Release && swipe.completes(threshold, fling) &&
                        viewModel.newChat(alreadyNew) {
                            // SpringSpec preserves the finger's release speed; 1px threshold prevents a slow tail hitch.
                            animate(offset, -width, -swipe.velocity, Motion.settle(visibilityThreshold = 1f)) { value, _ ->
                                offset = value
                            }
                            slid = true
                        }
                    if (!changed) {
                        val reboundVelocity = if (state.emptyNewChat) (-swipe.velocity).coerceAtLeast(0f) else -swipe.velocity
                        animate(offset, 0f, reboundVelocity, Motion.settle(visibilityThreshold = 1f)) { value, _ -> offset = value }
                    }
                }
            }
        })
        val timeline = state.timeline
        val showEmpty = timeline.records.isEmpty() && timeline.pending.isEmpty() && !state.loading && !state.running
        Box(Modifier.fillMaxSize().padding(top = padding.calculateTopPadding()).clipToBounds()) {
        Layout(
            modifier = Modifier.fillMaxSize(),
            content = {
                Box(
                    Modifier
                        .fillMaxSize()
                        .onSizeChanged { pageWidth = it.width }
                        .pointerInput(showEmpty, modelSheet, state.view) {
                            if (!showEmpty || modelSheet) return@pointerInput
                            awaitEachGesture {
                                val down = awaitFirstDown(requireUnconsumed = false)
                                val drag = awaitChatDragStart(down) ?: return@awaitEachGesture
                                var total = drag.horizontalOverSlop ?: return@awaitEachGesture
                                val direction = if (total > 0f) ChatSwipeDirection.Right else ChatSwipeDirection.Left
                                val sign = if (direction == ChatSwipeDirection.Right) 1f else -1f
                                drag.change.consume()
                                handleSwipe(ChatSwipe(direction, ChatSwipePhase.Drag, total * sign))
                                // A quick flick may move only once more: the speed counts from the touch.
                                val tracker = VelocityTracker()
                                tracker.addPosition(down.uptimeMillis, down.position)
                                tracker.addPosition(drag.change.uptimeMillis, drag.change.position)
                                val finished = horizontalDrag(drag.change.id) { change ->
                                    tracker.addPosition(change.uptimeMillis, change.position)
                                    total += change.positionChange().x
                                    change.consume()
                                    handleSwipe(ChatSwipe(direction, ChatSwipePhase.Drag, (total * sign).coerceAtLeast(0f)))
                                }
                                val phase = if (finished) ChatSwipePhase.Release else ChatSwipePhase.Cancel
                                val velocity = if (finished) tracker.calculateVelocity().x * sign else 0f
                                handleSwipe(ChatSwipe(direction, phase, (total * sign).coerceAtLeast(0f), velocity))
                            }
                        },
                ) {
                    ChatWebView(
                        viewModel = viewModel,
                        bottomInsetCssPx = readWebBottomInsetCssPx,
                        topInsetCssPx = readWebTopInsetCssPx,
                        visible = !showEmpty && !(state.loading && timeline.records.isEmpty() && timeline.pending.isEmpty()),
                        onNavigationSwipe = handleSwipe,
                        onRenderErrorChange = { message, reload ->
                            webRenderError = message
                            webReloadAction = reload
                        },
                        modifier = Modifier.fillMaxSize().graphicsLayer {
                            translationX = offset
                            translationY = -keyboard.px(this).toFloat()
                            alpha = shown.value
                        },
                    )
                    if (state.loading && timeline.records.isEmpty() && timeline.pending.isEmpty()) {
                        SnapshotProgress(Modifier.align(Alignment.Center))
                    }
                    if (showEmpty) {
                        Box(
                            Modifier.fillMaxSize().keyboardPadding(keyboard).graphicsLayer {
                                translationX = offset
                                alpha = shown.value
                            },
                        ) { EmptyChat(Modifier.padding(bottom = inputSpace)) }
                    }
                    if (pulling && !state.emptyNewChat) {
                        Box(
                            Modifier.fillMaxSize().keyboardPadding(keyboard)
                                .graphicsLayer { translationX = size.width + offset },
                        ) { EmptyChat(Modifier.padding(bottom = inputSpace)) }
                    }
                }
                // The conversation stops at the input's band: nothing shows beside or below the input
                // (the owner chose a plain cut over a blur, 2026-12-03).
                Column(
                    Modifier
                        .fillMaxWidth()
                        .liftedBy(keyboard)
                        .background(MaterialTheme.colorScheme.background)
                        .navigationBarsPadding(),
                ) {
                    key(state.conversationKey) {
                        InputArea(
                            state = state,
                            viewModel = viewModel,
                            growth = growth,
                            onInputSettled = { inputHiddenTop = growth.grownPx },
                            openProviders = openProviders,
                            answerFocus = answerFocus,
                            consumedFocusTick = consumedFocusTick,
                            onFocusConsumed = { consumedFocusTick = it },
                            openModelSheet = { setModelSheet(true) },
                        )
                    }
                }
            },
        ) { (page, input), constraints ->
            // The input is measured first: its opening, known in this same pass, places the page.
            // Rest height stays fixed at the single-row capsule + margins + nav bar, so opening,
            // typing extra lines, attachments, and the edit banner all translate the page smoothly
            // without sending per-frame inset messages to WebView.
            val band = input.measure(constraints.copy(minHeight = 0))
            if (inputBandPx != band.height) inputBandPx = band.height
            val restBand = if (growth.restCapsulePx > 0) {
                (growth.restCapsulePx + (INPUT_BOX_VERTICAL_PADDING * 2).roundToPx() + navBars.getBottom(this)).coerceAtMost(band.height)
            } else {
                band.height
            }
            val grown = (band.height - restBand).coerceAtLeast(0)
            growth.grownPx = grown
            if (inputRest != restBand) inputRest = restBand
            if (!growth.animating && inputHiddenTop != grown) inputHiddenTop = grown
            val content = page.measure(constraints)
            layout(constraints.maxWidth, constraints.maxHeight) {
                content.placeWithLayer(0, 0) { translationY = -grown.toFloat() }
                band.place(0, constraints.maxHeight - band.height)
            }
        }
        // Rendered above the translating Layout so keyboard or composer growth never pushes it off-screen.
        webRenderError?.let { message ->
            Surface(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .padding(12.dp),
                color = MaterialTheme.colorScheme.errorContainer,
                shape = MaterialTheme.shapes.medium,
                tonalElevation = 2.dp,
            ) {
                Row(
                    modifier = Modifier
                        .background(MaterialTheme.colorScheme.errorContainer)
                        .padding(horizontal = 14.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text(
                        message,
                        color = MaterialTheme.colorScheme.onErrorContainer,
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.weight(1f),
                    )
                    TextButton(
                        onClick = { webReloadAction() },
                        colors = ButtonDefaults.textButtonColors(
                            contentColor = MaterialTheme.colorScheme.onErrorContainer,
                        ),
                    ) {
                        Text(stringResource(R.string.chat_web_reload))
                    }
                }
            }
        }
        }
    }
    InWindowModelSheet(
        visible = modelSheet,
        state = state,
        viewModel = viewModel,
        keyboard = keyboard,
        onDismiss = { setModelSheet(false) },
    )
    // Anchor above the input band + keyboard and draw above InWindowModelSheet so prompts never
    // block typing/sending or get hidden behind the model sheet scrim.
    SnackbarHost(
        hostState = snackbar,
        modifier = Modifier
            .align(Alignment.BottomCenter)
            .offset { IntOffset(0, -(inputBandPx + keyboard.px(this))) },
    )
    }
    state.regeneratingSeq?.let { targetSeq ->
        val sheetState = rememberModalBottomSheetState()
        val sheetScope = rememberCoroutineScope()
        var picked by remember(targetSeq) { mutableStateOf(false) }
        ModalBottomSheet(
            onDismissRequest = viewModel::dismissRegenerate,
            sheetState = sheetState,
        ) {
            Text(
                stringResource(R.string.chat_regenerate_with),
                style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.padding(horizontal = 24.dp, vertical = 8.dp),
            )
            val later = remember(targetSeq, state.timeline.records.size, state.view) { viewModel.turnsAfter(targetSeq) }
            if (later > 0) {
                Text(
                    pluralStringResource(R.plurals.chat_regenerate_removes, later, later),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.padding(horizontal = 24.dp),
                )
            }
            LazyColumn(Modifier.navigationBarsPadding()) {
                modelChoices(state.providers, state.recentModels, state.modelRef) { reference ->
                    if (picked) return@modelChoices
                    picked = true
                    viewModel.regenerate(targetSeq, reference.takeIf { it != state.modelRef })
                    sheetScope.launch { sheetState.hide() }.invokeOnCompletion { viewModel.dismissRegenerate() }
                }
            }
        }
    }
    state.summaryDialogText?.let { summaryText ->
        AlertDialog(
            onDismissRequest = viewModel::dismissSummary,
            title = { Text(stringResource(R.string.chat_summary)) },
            text = {
                Box(Modifier.verticalScroll(rememberScrollState())) {
                    SelectionContainer {
                        Text(summaryText, style = MaterialTheme.typography.bodyMedium)
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = viewModel::dismissSummary) {
                    Text(stringResource(R.string.action_close))
                }
            },
        )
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

@Composable
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
private fun InputArea(
    state: ChatState,
    viewModel: ChatViewModel,
    growth: InputGrowth,
    onInputSettled: () -> Unit,
    openProviders: () -> Unit,
    answerFocus: Int,
    consumedFocusTick: Int,
    onFocusConsumed: (Int) -> Unit,
    openModelSheet: () -> Unit,
) {
    // The input belongs to one conversation (the caller keys it by `view`): leaving keeps the
    // draft for that conversation, coming back restores it.
    val conversation by rememberUpdatedState(state.sessionId)
    val saved = remember { viewModel.takeInputDraft(state.sessionId) }
    val input = rememberTextFieldState(saved.text)
    val text = input.text
    var sheet by rememberSaveable { mutableStateOf<String?>(null) }
    // A sheet opened while typing takes the keyboard for a moment; it comes back when the sheet goes.
    var refocus by remember { mutableStateOf(false) }
    val files = remember { mutableStateListOf<PendingAttachment>().apply { addAll(saved.files) } }
    val editing = state.editing
    val editingNow by rememberUpdatedState(editing)
    // What the input held before an edit took it over, given back when the edit ends.
    var beforeEdit by remember { mutableStateOf("") }
    var wasEditing by remember { mutableStateOf(false) }
    val focus = remember { FocusRequester() }
    var focused by remember { mutableStateOf(false) }
    val focusedNow by rememberUpdatedState(focused)
    DisposableEffect(Unit) {
        onDispose {
            if (editingNow != null) {
                viewModel.updateEditDraft(input.text.toString())
                viewModel.keepInputDraft(conversation, InputDraft(beforeEdit, files.toList()))
            } else {
                viewModel.keepInputDraft(conversation, InputDraft(input.text.toString(), files.toList()))
            }
        }
    }
    LaunchedEffect(editing?.seq) {
        if (editing != null) {
            if (!wasEditing) beforeEdit = input.text.toString()
            wasEditing = true
            input.setTextAndPlaceCursorAtEnd(editing.draft)
            focus.requestFocus()
        } else {
            wasEditing = false
        }
    }
    val keyboard = LocalSoftwareKeyboardController.current
    LaunchedEffect(sheet) {
        if (sheet == null && refocus) {
            refocus = false
            focus.requestFocus()
            keyboard?.show()
        }
    }
    val pickImage = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
        if (uri != null && files.none { it.uri == uri }) {
            files += viewModel.describe(uri, image = true)
        }
        if (refocus) {
            refocus = false
            focus.requestFocus()
            keyboard?.show()
        }
    }
    // The keyboard put away by the system (back, a swipe) takes the focus with it as it starts to
    // leave, so the input goes back to rest with the keyboard, not after it.
    val focusManager = LocalFocusManager.current
    val density = LocalDensity.current
    val keyboardTarget = WindowInsets.imeAnimationTarget
    LaunchedEffect(keyboardTarget, density) {
        var shown = false
        snapshotFlow { keyboardTarget.getBottom(density) > 0 }.collect { up ->
            if (up) {
                shown = true
            } else if (shown) {
                shown = false
                if (focusedNow) focusManager.clearFocus()
            }
        }
    }
    val noModelTexts = noModelTexts()
    val noModelReason = state.noModelReason
    val waiting = state.waiting
    LaunchedEffect(answerFocus) {
        if (answerFocus > 0) {
            focus.requestFocus()
            keyboard?.show()
        }
    }
    LaunchedEffect(state.focusInputTick, state.hasModel, state.loaded) {
        if (state.focusInputTick > consumedFocusTick && (state.hasModel || !state.loaded)) {
            onFocusConsumed(state.focusInputTick)
            focus.requestFocus()
            keyboard?.show()
        }
    }
    // The hint says what a message does now: answer the question, join the running turn, start
    // one, or, with no model to start it, why not (ui.md §2.2).
    val noModel = noModelReason.takeIf { state.loaded }
    val placeholder = when {
        waiting -> stringResource(R.string.chat_hint_answer)
        state.running && editing == null -> stringResource(R.string.chat_hint_running)
        noModel != null -> noModelTexts(noModel)
        else -> state.modelRef?.substringAfter('/')?.let { stringResource(R.string.chat_placeholder, it) }
            ?: stringResource(R.string.chat_tap_to_send)
    }
    val endEdit = {
        viewModel.cancelEdit()
        input.setTextAndPlaceCursorAtEnd(beforeEdit)
    }
    // A sheet over the input keeps it open, and gives the keyboard back if it took it.
    val openSheet = { name: String ->
        refocus = focused
        sheet = name
    }
    val canSend = (text.isNotBlank() || (files.isNotEmpty() && editing == null && !waiting)) &&
        !state.sending &&
        (editing == null || state.canEditMessage)
    val noVisionNotice = stringResource(R.string.chat_no_vision)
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
            // With no model a new message cannot start; send leads to where one is added, and the draft stays.
            noModel != null && !state.running -> openProviders()
            // Do not silently send queued images after switching to a text-only model.
            state.model?.vision == false && files.any { it.image } -> viewModel.notice(noVisionNotice)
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
    // At rest the draft shows in the one row between the keys; a draft that takes more keeps
    // the input open even with the keyboard down.
    val textStyle = MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface)
    val measurer = rememberTextMeasurer()
    var restWidth by remember { mutableIntStateOf(0) }
    val singleLineHeight = remember(textStyle, density) {
        measurer.measure("Ag", textStyle).size.height + with(density) { 12.dp.roundToPx() }
    }
    val draft = text.toString()
    val fitsOneRow = remember(draft, restWidth, textStyle) {
        draft.isEmpty() || (restWidth > 0 && '\n' !in draft &&
            measurer.measure(draft, textStyle, constraints = Constraints(maxWidth = restWidth)).lineCount <= 1)
    }
    val open = focused || refocus || editing != null || files.isNotEmpty() || !fitsOneRow
    val progress = animateFloatAsState(if (open) 1f else 0f, Motion.standard(Motion.MEDIUM), label = "open")
    var trayFiles by remember { mutableStateOf(files.toList()) }
    if (files.isNotEmpty()) trayFiles = files.toList()
    val trayProgress = animateFloatAsState(
        if (files.isNotEmpty()) 1f else 0f,
        if (files.isNotEmpty()) Motion.enter(Motion.MEDIUM) else Motion.exit(Motion.MEDIUM),
        label = "tray",
    )
    val editTransition = remember { MutableTransitionState(editing != null) }.apply { targetState = editing != null }
    val settledCallback by rememberUpdatedState(onInputSettled)
    val inputAnimating = (open && progress.value < 1f) ||
        (!open && progress.value > 0f) ||
        (files.isNotEmpty() && trayProgress.value < 1f) ||
        (files.isEmpty() && trayProgress.value > 0f) ||
        editTransition.currentState != editTransition.targetState
    growth.animating = inputAnimating
    LaunchedEffect(inputAnimating) {
        if (!inputAnimating) settledCallback()
    }
    // A tap anywhere on the input's band that no key takes opens the input, not only one on
    // the line of text.
    Column(
        Modifier.fillMaxWidth().pointerInput(Unit) {
            detectTapGestures {
                focus.requestFocus()
                keyboard?.show()
            }
        },
    ) {
        // Back ends the edit instead of leaving the App.
        if (editing != null) BackHandler(onBack = endEdit)
        // The banner shows the edit it was opened for while it closes.
        var bannerEdit by remember { mutableStateOf(editing) }
        if (editing != null && editing != bannerEdit) bannerEdit = editing
        AnimatedVisibility(
            visibleState = editTransition,
            enter = expandVertically(Motion.enter(Motion.MEDIUM)) + fadeIn(Motion.enter(Motion.MEDIUM)),
            exit = shrinkVertically(Motion.exit(Motion.MEDIUM)) + fadeOut(Motion.exit(Motion.MEDIUM)),
        ) {
            bannerEdit?.let { EditBanner(it, cancel = endEdit) }
        }
        InputBox {
            ComposerLayout(
                progress = { progress.value },
                trayProgress = { trayProgress.value },
                singleLineHeightPx = singleLineHeight,
                growth = growth,
                onRestWidth = { restWidth = it },
                tray = if (files.isEmpty() && trayProgress.value == 0f) null else ({
                    // Many attachments scroll in a short strip: the text and the keys keep their room.
                    FlowRow(
                        Modifier.heightIn(max = ATTACHMENTS_MAX_HEIGHT).verticalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        trayFiles.forEach { file ->
                            Pill(
                                label = file.name,
                                leading = if (file.image) Icons.Outlined.Image else Icons.Outlined.AttachFile,
                                trailing = Icons.Outlined.Close,
                                trailingDescription = stringResource(R.string.chat_remove_attachment),
                                onClick = { files.remove(file) },
                            )
                        }
                    }
                }),
                // Attachments go with a new message or an interjection, never with an answer or an edit.
                leading = {
                    AttachButton(
                        enabled = !waiting && editing == null,
                        vision = state.model?.vision == true,
                        pickImage = {
                            refocus = focused
                            pickImage.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                        },
                        pickFile = { openSheet("files") },
                    )
                },
                field = {
                    Box(Modifier.padding(vertical = 6.dp)) {
                        InputField(
                            input,
                            placeholder,
                            Modifier.focusRequester(focus).onFocusChanged { focused = it.isFocused },
                            lineLimits = TextFieldLineLimits.MultiLine(maxHeightInLines = 8),
                        )
                    }
                },
                footer = {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        // The model choice takes what the row leaves.
                        Box(Modifier.weight(1f)) {
                            Pill(
                                label = listOfNotNull(
                                    state.agentName.takeIf { it != ChatState.DEFAULT_AGENT },
                                    state.modelRef?.substringAfter('/'),
                                ).joinToString(" · ").ifEmpty { stringResource(R.string.chat_model) },
                                trailing = Icons.Outlined.ExpandMore,
                                enabled = !waiting && !state.sending,
                                // With no model to choose, a sheet would open empty: say why instead.
                                onClick = { if (state.hasModel) openModelSheet() else noModelReason?.let { viewModel.notice(noModelTexts(it)) } },
                            )
                        }
                    }
                },
                // During a run an empty input's key stops the run; with text it joins the run.
                trailing = {
                    val stops = (waiting || state.running && files.isEmpty()) && text.isBlank() && editing == null
                    Crossfade(stops, animationSpec = Motion.standard(Motion.SHORT), label = "send") { stop ->
                        if (stop) {
                            RoundButton(Icons.Filled.Stop, stringResource(R.string.chat_stop), filled = true, onClick = viewModel::stop)
                        } else {
                            RoundButton(
                                Icons.Filled.ArrowUpward,
                                stringResource(if (state.running && !waiting && editing == null) R.string.chat_interject else R.string.chat_send),
                                enabled = canSend,
                                filled = true,
                                onClick = submit,
                            )
                        }
                    }
                },
            )
        }
    }
    if (sheet == "files") {
        FilePicker(
            viewModel = viewModel,
            close = { sheet = null },
            attachedPaths = files.mapNotNullTo(HashSet()) { it.path },
        ) { paths ->
            paths.filter { path -> files.none { it.path == path } }.forEach { path ->
                files += PendingAttachment(uri = null, name = path.substringAfterLast('/'), image = false, path = path)
            }
        }
    }
}

/**
 * In-window model & agent selector (O13): avoids opening a focus-stealing Dialog window so the
 * input keeps focus and the soft keyboard stays up while switching models or agents.
 */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun InWindowModelSheet(
    visible: Boolean,
    state: ChatState,
    viewModel: ChatViewModel,
    keyboard: KeyboardLift,
    onDismiss: () -> Unit,
) {
    // One normalized reveal [0..1] drives scrim, slide and drag-to-dismiss, so a dragged release
    // continues seamlessly from its position and speed without snapping on quick reopen.
    var mounted by remember { mutableStateOf(visible) }
    if (visible) mounted = true
    val reveal = remember { Animatable(if (visible) 1f else 0f) }
    var dismissVelocity by remember { mutableFloatStateOf(0f) }
    var sheetHeight by remember { mutableIntStateOf(0) }
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val fling = with(density) { Motion.FlingVelocity.toPx() }
    val dragThreshold = with(density) { 56.dp.toPx() }
    val statusTopDp = with(density) { WindowInsets.statusBars.getTop(density).toDp() }
    val dismissLabel = stringResource(R.string.action_cancel)
    val sheetPaneTitle = stringResource(R.string.chat_model)
    LaunchedEffect(visible) {
        if (visible) {
            dismissVelocity = 0f
            reveal.animateTo(1f, Motion.enter(Motion.MEDIUM))
        } else if (mounted) {
            val velocity = dismissVelocity
            dismissVelocity = 0f
            if (velocity != 0f) {
                reveal.animateTo(0f, Motion.settleFraction(), initialVelocity = velocity)
            } else {
                reveal.animateTo(0f, Motion.exit(Motion.MEDIUM))
            }
            mounted = false
        }
    }
    if (!mounted) return
    BackHandler(enabled = visible, onBack = onDismiss)
    BoxWithConstraints(
        Modifier
            .fillMaxSize()
            .pointerInput(visible, sheetHeight, fling, dragThreshold) {
                if (!visible) return@pointerInput
                // Stationary root coordinates prevent translationY feedback oscillation while dragging.
                // Child LazyColumn runs first on Main pass; unconsumed downward drags pull the sheet down.
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    val drag = awaitChatDragStart(down) ?: return@awaitEachGesture
                    if (drag.horizontalOverSlop != null) {
                        drag.change.consume()
                        return@awaitEachGesture
                    }
                    val vertical = drag.change.position.y - down.position.y
                    val visibleBottom = size.height - keyboard.hiddenTop
                    val sheetTop = visibleBottom - sheetHeight
                    if (sheetHeight <= 0 || down.position.y < sheetTop || vertical <= 0f) {
                        drag.change.consume()
                        return@awaitEachGesture
                    }
                    drag.change.consume()
                    val origin = reveal.value
                    var displacement = vertical
                    scope.launch {
                        reveal.snapTo((origin - displacement / sheetHeight.toFloat()).coerceIn(0f, 1f))
                    }
                    val tracker = VelocityTracker()
                    tracker.addPosition(down.uptimeMillis, down.position)
                    tracker.addPosition(drag.change.uptimeMillis, drag.change.position)
                    val finished = verticalDrag(drag.change.id) { change ->
                        tracker.addPosition(change.uptimeMillis, change.position)
                        displacement += change.positionChange().y
                        change.consume()
                        scope.launch {
                            reveal.snapTo((origin - displacement / sheetHeight.toFloat()).coerceIn(0f, 1f))
                        }
                    }
                    val vy = if (finished) tracker.calculateVelocity().y else 0f
                    val revealVelocity = -vy / sheetHeight.toFloat()
                    if (finished && (vy >= fling || displacement >= dragThreshold || reveal.value < 2f / 3f)) {
                        dismissVelocity = revealVelocity
                        onDismiss()
                    } else {
                        scope.launch {
                            reveal.animateTo(1f, Motion.settleFraction(), initialVelocity = revealVelocity)
                        }
                    }
                }
            },
    ) {
        val keyboardDp = with(density) { keyboard.hiddenTop.toDp() }
        val maxListHeight = (maxHeight - statusTopDp - keyboardDp - 96.dp).coerceIn(140.dp, 360.dp)
        val scrimClick = if (visible) {
            Modifier
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    role = Role.Button,
                    onClickLabel = dismissLabel,
                    onClick = onDismiss,
                )
                .semantics { contentDescription = dismissLabel }
        } else {
            Modifier
        }
        Box(
            Modifier
                .fillMaxSize()
                .graphicsLayer { alpha = reveal.value }
                .background(Color.Black.copy(alpha = 0.32f))
                .then(scrimClick),
        )
        Surface(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .onSizeChanged { sheetHeight = it.height }
                .graphicsLayer {
                    translationY = (1f - reveal.value) * size.height - keyboard.px(this).toFloat()
                }
                .pointerInput(Unit) { detectTapGestures {} }
                .semantics {
                    paneTitle = sheetPaneTitle
                    dismiss { onDismiss(); true }
                },
            shape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp),
            color = MaterialTheme.colorScheme.surfaceContainerLow,
            tonalElevation = 1.dp,
        ) {
            Column(Modifier.fillMaxWidth().navigationBarsPadding()) {
                Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                    BottomSheetDefaults.DragHandle()
                }
                val recent = state.recentModels
                val choose = { reference: String ->
                    viewModel.chooseModel(reference)
                    onDismiss()
                }
                LazyColumn(Modifier.heightIn(max = maxListHeight)) {
                    if (state.agents.size > 1 || (state.sessionId != null && state.agent == null && state.agents.isNotEmpty())) {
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
                        if (recent.isEmpty()) item { SheetHeader(stringResource(R.string.chat_model)) }
                    }
                    modelChoices(state.providers, recent, state.modelRef, choose)
                }
            }
        }
    }
}

/**
 * The models to choose from, one shape wherever a model is picked (ui.md §2.2): the recently used
 * ones first when [recent] has any, then every offered model under its provider.
 */
internal fun LazyListScope.modelChoices(providers: List<ProviderInfo>, recent: List<String>, selected: String?, choose: (String) -> Unit) {
    if (recent.isNotEmpty()) {
        item { SheetHeader(stringResource(R.string.chat_model_recent)) }
        items(recent, key = { "recent/$it" }) { reference ->
            val (provider, name) = reference.split('/', limit = 2)
            ModelChoiceRow(name, provider, reference == selected) { choose(reference) }
        }
        item { SheetHeader(stringResource(R.string.chat_model_all)) }
    }
    providers.forEach { provider ->
        items(provider.availableModels, key = { "${provider.name}/${it.name}" }) { model ->
            val reference = "${provider.name}/${model.name}"
            ModelChoiceRow(model.name, provider.name, reference == selected) { choose(reference) }
        }
    }
}

/** One choice of a model list; screen readers hear it as a radio button, chosen or not. */
@Composable
internal fun ModelChoiceRow(name: String, provider: String?, selected: Boolean, choose: () -> Unit) {
    ListItem(
        headlineContent = { Text(name) },
        supportingContent = provider?.let { { Text(it) } },
        trailingContent = { if (selected) Icon(Icons.Outlined.Check, null) },
        modifier = Modifier.selectable(selected = selected, role = Role.RadioButton, onClick = choose),
    )
}

/** Shown while an opened conversation's records are on their way; a quick read never flashes it. */
@Composable
private fun SnapshotProgress(modifier: Modifier) {
    var shown by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        delay(SNAPSHOT_PROGRESS_DELAY_MILLIS)
        shown = true
    }
    if (shown) CircularProgressIndicator(modifier)
}

private const val SNAPSHOT_PROGRESS_DELAY_MILLIS = 300L

/** The round keys' size, and the gap that keeps them off the capsule's edge. */
private val KEY_GAP = 8.dp
/** Where the text sits once it has a row of its own. */
private val OPEN_TEXT_INSET = 14.dp

/**
 * The input's capsule (ui.md §2.2). At rest it is one row: the plus, the text and the send key.
 * While typing it opens: the text takes a row of its own above, the keys stay at the bottom
 * corners, and the switches fade in between them. One value, [progress] from 0 (rest) to 1
 * (open), moves the height, the text's place and width, and the switches together, so opening
 * is one motion. [onRestWidth] reports how wide the text is at rest, for the caller to tell
 * whether a draft still fits that row; [growth] gets how far it stands above its rest height.
 */
@Composable
private fun ComposerLayout(
    progress: () -> Float,
    trayProgress: () -> Float,
    singleLineHeightPx: Int,
    growth: InputGrowth,
    onRestWidth: (Int) -> Unit,
    tray: (@Composable () -> Unit)?,
    leading: @Composable () -> Unit,
    field: @Composable () -> Unit,
    footer: @Composable () -> Unit,
    trailing: @Composable () -> Unit,
) {
    val reportRestWidth by rememberUpdatedState(onRestWidth)
    Layout(contents = listOf(tray ?: {}, leading, field, footer, trailing)) { slots, constraints ->
        val (trays, leads, fields, footers, trails) = slots
        val t = progress()
        val trayT = trayProgress()
        val width = constraints.maxWidth
        val pad = KEY_GAP.roundToPx()
        val key = InputButtonSize.roundToPx()
        val inset = OPEN_TEXT_INSET.roundToPx()
        val restX = pad + key + pad
        val restWidth = (width - 2 * restX).coerceAtLeast(0)
        reportRestWidth(restWidth)
        val openWidth = (width - 2 * inset).coerceAtLeast(0)
        val fieldWidth = lerp(restWidth, openWidth, t)
        val trayPlaceable = trays.firstOrNull()?.measure(Constraints(maxWidth = openWidth))
        val text = fields.first().measure(Constraints.fixedWidth(fieldWidth))
        val lead = leads.first().measure(Constraints())
        val trail = trails.first().measure(Constraints())
        val foot = footers.first().measure(Constraints.fixedWidth(restWidth))
        val trayHeight = trayPlaceable?.let { lerp(0, it.height + pad, trayT) } ?: 0
        val restHeight = maxOf(key, singleLineHeightPx) + 2 * pad
        val openHeight = inset + trayHeight + text.height + pad + key + pad
        val height = lerp(restHeight, openHeight, t)
        growth.restCapsulePx = restHeight
        layout(width, height) {
            val keysY = height - pad - key
            if (trayT > 0f) {
                trayPlaceable?.placeRelativeWithLayer(inset, inset) {
                    alpha = t * trayT
                    clip = true
                }
            }
            text.placeRelative(
                lerp(restX, inset, t),
                lerp((restHeight - text.height) / 2, inset + trayHeight, t),
            )
            lead.placeRelative(pad + (key - lead.width) / 2, keysY + (key - lead.height) / 2)
            trail.placeRelative(width - pad - key + (key - trail.width) / 2, keysY + (key - trail.height) / 2)
            // The switches come in over the second part of the motion and leave over its first.
            if (t > 0f) {
                foot.placeRelativeWithLayer(restX, keysY + (key - foot.height) / 2) {
                    alpha = ((t - FOOTER_FADE_START) / (1f - FOOTER_FADE_START)).coerceIn(0f, 1f)
                }
            }
        }
    }
}

private const val FOOTER_FADE_START = 0.35f

/**
 * Shared measure-phase metrics for the input band so the outer Layout lifts WebView in the same
 * frame without sending per-frame inset messages during composer animations.
 */
private class InputGrowth {
    var restCapsulePx = 0
    var grownPx = 0
    var animating = false
}

private fun lerp(from: Int, to: Int, fraction: Float): Int = (from + (to - from) * fraction).roundToInt()

/** The message being edited, above the input that holds it, with what else the edit replaces. */
@Composable
private fun EditBanner(editing: Editing, cancel: () -> Unit) {
    Row(Modifier.padding(start = 24.dp, end = 12.dp).fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.Outlined.Edit, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.primary)
        Spacer(Modifier.width(8.dp))
        Column(Modifier.weight(1f)) {
            InputCaption(stringResource(R.string.chat_editing))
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
private fun AttachButton(enabled: Boolean, vision: Boolean, pickImage: () -> Unit, pickFile: () -> Unit) {
    var open by remember { mutableStateOf(false) }
    // The menu does not take focus (the keyboard stays), so it gets no back press of its own:
    // the page's handler closes it first.
    BackHandler(enabled = open) { open = false }
    Box {
        RoundButton(
            Icons.Outlined.Add,
            stringResource(R.string.chat_attach),
            enabled = enabled,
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
/** A keyboard height jump larger than this when no system animation ran is eased smoothly. */
private val KEYBOARD_JUMP_THRESHOLD = 48.dp

/**
 * How far the keyboard lifts the page above the navigation bar: the one source for everything
 * that moves with the keyboard. While the system animates the keyboard (its target differs from
 * where it is) this is the keyboard's own frame, read in the draw or layout phase, so the page
 * moves in that same frame. Only a keyboard that appears at once without a system animation is
 * eased by [eased], without letting unrelated inset ticks cancel the in-flight transition.
 */
@Stable
private class KeyboardLift(
    private val ime: WindowInsets,
    private val target: WindowInsets,
    private val navigation: WindowInsets,
    initial: Float,
    private val jumpThresholdPx: Float,
    initialVisible: Boolean,
) {
    val eased = Animatable(initial)
    var sawSystemAnimation = false
    var imeVisible by mutableStateOf(initialVisible)

    /**
     * The conversation's top that the lift hides, for the page to clear: raised as soon as a
     * keyboard starts to open and lowered once it has closed, so it never falls short of the
     * hidden part.
     */
    var hiddenTop by mutableIntStateOf(initial.roundToInt())

    fun raw(density: Density): Int =
        if (!imeVisible && !animating(density)) 0
        else (ime.getBottom(density) - navigation.getBottom(density)).coerceAtLeast(0)

    fun targetRaw(density: Density): Int =
        if (!imeVisible && !animating(density)) 0
        else (target.getBottom(density) - navigation.getBottom(density)).coerceAtLeast(0)

    fun animating(density: Density): Boolean = target.getBottom(density) != ime.getBottom(density)

    fun px(density: Density): Int {
        val raw = raw(density)
        if (animating(density)) return raw
        return if (eased.isRunning || (!sawSystemAnimation && abs(raw - eased.value) > jumpThresholdPx)) {
            eased.value.roundToInt()
        } else {
            raw
        }
    }
}

@Composable
@OptIn(ExperimentalLayoutApi::class)
private fun rememberKeyboardLift(): KeyboardLift {
    val density = LocalDensity.current
    val view = LocalView.current
    val orientation = LocalConfiguration.current.orientation
    val ime = WindowInsets.ime
    val animationTarget = WindowInsets.imeAnimationTarget
    val navigation = WindowInsets.navigationBars
    val imeVisible = WindowInsets.isImeVisible
    val jumpThresholdPx = with(density) { KEYBOARD_JUMP_THRESHOLD.toPx() }
    val lift = remember(ime, animationTarget, navigation, density, jumpThresholdPx) {
        val now = Snapshot.withoutReadObservation {
            if (!imeVisible) 0 else (ime.getBottom(density) - navigation.getBottom(density)).coerceAtLeast(0)
        }
        KeyboardLift(ime, animationTarget, navigation, now.toFloat(), jumpThresholdPx, imeVisible)
    }
    lift.imeVisible = imeVisible
    // Re-sync WindowInsets on orientation changes so stale IME insets from landscape never linger.
    LaunchedEffect(orientation) {
        view.requestApplyInsets()
        delay(120)
        view.requestApplyInsets()
    }
    val instant = animationsOff()
    LaunchedEffect(lift, density, instant, jumpThresholdPx) {
        var easeJob: Job? = null
        var easeTarget: Int? = null
        snapshotFlow { Triple(lift.raw(density), lift.targetRaw(density), lift.animating(density)) }
            .collect { (raw, target, animating) ->
                when {
                    animating -> {
                        lift.sawSystemAnimation = true
                        easeJob?.cancel()
                        easeJob = null
                        easeTarget = null
                        lift.hiddenTop = max(lift.hiddenTop, target)
                        lift.eased.snapTo(raw.toFloat())
                    }
                    lift.sawSystemAnimation -> {
                        // System IME animation just finished: commit its final frame without triggering fallback ease.
                        lift.sawSystemAnimation = false
                        easeJob?.cancel()
                        easeJob = null
                        easeTarget = null
                        lift.eased.snapTo(raw.toFloat())
                        lift.hiddenTop = raw
                    }
                    !instant && abs(raw - lift.eased.value) > jumpThresholdPx -> {
                        if (easeJob?.isActive == true && easeTarget == raw) return@collect
                        easeJob?.cancel()
                        easeTarget = raw
                        lift.hiddenTop = max(lift.hiddenTop, raw)
                        easeJob = launch {
                            lift.eased.animateTo(raw.toFloat(), Motion.standard(Motion.MEDIUM))
                            lift.hiddenTop = raw
                            easeTarget = null
                        }
                    }
                    easeJob?.isActive != true -> {
                        lift.eased.snapTo(raw.toFloat())
                        lift.hiddenTop = raw
                    }
                    else -> {
                        // Minor height adjustment (e.g. suggestion strip toggle) while fallback ease is running.
                        lift.hiddenTop = max(lift.hiddenTop, raw)
                    }
                }
            }
    }
    return lift
}

private val INPUT_BOX_VERTICAL_PADDING = 8.dp

/** Moves the content up with the keyboard without laying it out again. */
private fun Modifier.liftedBy(lift: KeyboardLift): Modifier = graphicsLayer { translationY = -lift.px(this).toFloat() }

/** Leaves the keyboard's room below the content, for content laid out within what stays visible. */
private fun Modifier.keyboardPadding(lift: KeyboardLift): Modifier = layout { measurable, constraints ->
    val bottom = lift.px(this)
    val placeable = measurable.measure(constraints.offset(vertical = -bottom))
    layout(placeable.width, placeable.height + bottom) { placeable.place(0, 0) }
}

/** The input's frame: a rounded box with a hairline edge, nothing drawn outside its shape. */
@Composable
private fun InputBox(modifier: Modifier = Modifier, inset: Boolean = true, content: @Composable () -> Unit) {
    Box(
        (if (inset) Modifier.padding(horizontal = 12.dp, vertical = INPUT_BOX_VERTICAL_PADDING).fillMaxWidth() else Modifier)
            .inputFrame()
            .then(modifier),
    ) { content() }
}

/**
 * The fill of a control inside the input box (capsules, round buttons). The box is a tinted surface, so
 * controls take the lowest surface and a hairline: they stand apart in both themes. Accent fills need no edge.
 */
@Composable
private fun Modifier.controlFill(color: Color, accent: Boolean, shape: Shape): Modifier =
    background(color, shape).let { if (accent) it else it.border(1.dp, MaterialTheme.colorScheme.outlineVariant, shape) }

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
        !enabled -> colors.onSurface.copy(alpha = 0.38f)
        selected -> colors.onPrimaryContainer
        else -> colors.onSurface
    }
    Row(
        modifier
            .clip(shape)
            .controlFill(if (selected) colors.primaryContainer else colors.surfaceContainerLowest, selected, shape)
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
        leading?.let { Icon(it, null, Modifier.padding(end = 2.dp).size(16.dp), tint = content) }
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

/** A round icon button with a distinct fill inside the input. */
@Composable
private fun RoundButton(
    icon: ImageVector,
    description: String,
    enabled: Boolean = true,
    filled: Boolean = false,
    onClick: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val background = if (filled && enabled) colors.primary else colors.surfaceContainerLowest
    val tint = when {
        filled && enabled -> colors.onPrimary
        enabled -> colors.onSurface
        else -> colors.onSurface.copy(alpha = 0.38f)
    }
    Box(
        Modifier
            .size(InputButtonSize)
            .clip(CircleShape)
            .controlFill(background, filled && enabled, CircleShape)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) { Icon(icon, description, Modifier.size(20.dp), tint = tint) }
}

@Composable
@OptIn(ExperimentalFoundationApi::class)
private fun Drawer(
    sessions: List<SessionSummary>,
    currentId: String?,
    visible: Boolean,
    list: LazyListState,
    automatedExpanded: Boolean,
    toggleAutomated: () -> Unit,
    open: (String) -> Unit,
    newChat: () -> Unit,
    rename: (String, String, (Boolean) -> Unit) -> Unit,
    compact: (String) -> Unit,
    delete: (String) -> Unit,
    updatePending: Boolean,
    openSettings: () -> Unit,
) {
    var revealed by remember { mutableStateOf<String?>(null) }
    var renaming by remember { mutableStateOf<String?>(null) }
    var naming by remember { mutableStateOf(false) }
    var deleting by remember { mutableStateOf<SessionSummary?>(null) }
    // Clear transient drawer states on hide so a hidden drawer never leaks an active BackHandler.
    LaunchedEffect(visible) {
        if (!visible) {
            renaming = null
            revealed = null
        }
    }
    val (automated, manual) = remember(sessions) { ChatViewModel.partitionSessions(sessions) }
    val groups = remember(manual) { groupByDay(manual) }
    val anyBreathing = remember(sessions) { sessions.any { it.state in BreathingStates } }
    // One pulse for every breathing light, running only while the drawer can be seen.
    val pulse = if (visible && anyBreathing && !animationsOff()) {
        rememberInfiniteTransition(label = "status-pulse").animateFloat(
            initialValue = 0.35f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(tween(900, easing = FastOutSlowInEasing), RepeatMode.Reverse),
            label = "status-alpha",
        )
    } else {
        null
    }
    // A list read from its top stays at its top: a conversation that becomes the newest (or a
    // new "today") would otherwise land above the rows the list keeps in place.
    val atTop = remember(automated, groups) { list.firstVisibleItemIndex == 0 && list.firstVisibleItemScrollOffset == 0 }
    LaunchedEffect(automated, groups) { if (atTop) list.requestScrollToItem(0) }
    @Composable
    fun SessionRowItem(session: SessionSummary) {
        if (renaming == session.id) {
            InlineEditor(
                stringResource(R.string.chat_rename),
                session.title,
                cancel = { renaming = null },
                save = { title ->
                    naming = true
                    rename(session.id, title.trim()) { saved ->
                        naming = false
                        if (saved && renaming == session.id) renaming = null
                    }
                },
                enabled = !naming,
            )
        } else {
            SwipeSessionRow(
                session, session.id == currentId, revealed == session.id, pulse,
                reveal = { revealed = session.id },
                hide = { if (revealed == session.id) revealed = null },
                open = {
                    if (revealed == session.id) revealed = null else open(session.id)
                },
                rename = { revealed = null; renaming = session.id },
                compact = { revealed = null; compact(session.id) },
                delete = { revealed = null; deleting = session },
            )
        }
    }
    Column(Modifier.fillMaxHeight().then(if (renaming != null) Modifier.imePadding() else Modifier).padding(top = 8.dp)) {
        Row(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp, vertical = 4.dp)
                .clip(RoundedCornerShape(24.dp))
                .clickable(onClick = newChat)
                .padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(Icons.Outlined.AddComment, null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
            Spacer(Modifier.width(12.dp))
            Text(stringResource(R.string.chat_new), style = MaterialTheme.typography.titleSmall)
        }
        val folderChevron = animateFloatAsState(
            if (automatedExpanded) 0f else -90f,
            Motion.standard(Motion.MEDIUM),
            label = "folder-chevron",
        )
        LazyColumn(Modifier.weight(1f), state = list) {
            if (automated.isNotEmpty()) {
                item(key = "g_automated", contentType = "folder") {
                    val folderStatus = ChatViewModel.highestStatusLight(automated).orEmpty()
                    val folderState = stringResource(if (automatedExpanded) R.string.a11y_expanded else R.string.a11y_collapsed)
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 8.dp)
                            .clip(RoundedCornerShape(24.dp))
                            .clickable(onClickLabel = stringResource(if (automatedExpanded) R.string.a11y_collapse else R.string.a11y_expand)) {
                                toggleAutomated()
                            }
                            .semantics { stateDescription = folderState }
                            .padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(
                            Icons.Outlined.ExpandMore,
                            contentDescription = null,
                            modifier = Modifier
                                .size(20.dp)
                                .graphicsLayer { rotationZ = folderChevron.value },
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.width(8.dp))
                        Text(
                            stringResource(R.string.group_automated, automated.size),
                            style = MaterialTheme.typography.labelLarge,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.weight(1f),
                        )
                        SessionStatusLight(folderStatus, pulse)
                    }
                }
                if (automatedExpanded) {
                    items(automated, key = { it.id }, contentType = { "session" }) { session ->
                        Box(
                            Modifier.animateItem(
                                fadeInSpec = Motion.enter(Motion.MEDIUM),
                                placementSpec = Motion.standard(Motion.MEDIUM),
                                fadeOutSpec = Motion.exit(Motion.MEDIUM),
                            ),
                        ) {
                            SessionRowItem(session)
                        }
                    }
                }
            }
            groups.forEach { (group, sessions) ->
                item(key = "g$group", contentType = "day") {
                    Text(
                        stringResource(group),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(start = 16.dp, top = 16.dp, bottom = 4.dp),
                    )
                }
                items(sessions, key = { it.id }, contentType = { "session" }) { session ->
                    SessionRowItem(session)
                }
            }
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
        // The backend's state is not shown here: the conversation only opens over a running one.
        Row(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp, vertical = 6.dp)
                .clip(RoundedCornerShape(24.dp))
                .clickable(onClick = openSettings)
                .padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(Icons.Outlined.Settings, null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
            Spacer(Modifier.width(12.dp))
            Text(stringResource(R.string.settings_title), style = MaterialTheme.typography.titleSmall)
            // A newer release waits in Settings, the only place that offers it (owner, 2026-12-08).
            if (updatePending) {
                Spacer(Modifier.width(8.dp))
                Badge()
            }
        }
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

private val BreathingStates = setOf("running", "queued", "waiting")

/** [pulse] is the drawer's shared breathing alpha, null while it stands still. */
@Composable
private fun SessionStatusLight(state: String, pulse: State<Float>?) {
    val (tint, meaning) = when (state) {
        "running" -> RunningColor to R.string.session_running
        "queued" -> RunningColor to R.string.session_queued
        "waiting" -> WaitingColor to R.string.session_waiting
        "failed" -> FailedColor to R.string.session_failed
        "completed" -> CompletedColor to R.string.session_completed
        else -> return
    }
    val label = stringResource(meaning)
    // Read only while drawing, so breathing redraws the light without recomposing it.
    val alpha = pulse.takeIf { state in BreathingStates }
    Spacer(Modifier.width(10.dp))
    Box(
        Modifier
            .size(10.dp)
            .drawBehind { drawCircle(tint, alpha = alpha?.value ?: 1f) }
            .semantics { contentDescription = label },
    )
}

private val DrawerActionsWidth = 144.dp

@Composable
private fun SwipeSessionRow(
    session: SessionSummary,
    selected: Boolean,
    revealed: Boolean,
    pulse: State<Float>?,
    reveal: () -> Unit,
    hide: () -> Unit,
    open: () -> Unit,
    rename: () -> Unit,
    compact: () -> Unit,
    delete: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val shape = RoundedCornerShape(24.dp)
    val density = LocalDensity.current
    val width = with(density) { DrawerActionsWidth.toPx() }
    val fling = with(density) { Motion.FlingVelocity.toPx() }
    var offset by remember(session.id) { mutableFloatStateOf(0f) }
    var dragging by remember(session.id) { mutableStateOf(false) }
    var releaseVelocity by remember(session.id) { mutableFloatStateOf(0f) }
    val showActions by remember { derivedStateOf { offset > 0f } }
    val show by rememberUpdatedState(reveal)
    val dismiss by rememberUpdatedState(hide)
    val isRevealed by rememberUpdatedState(revealed)
    val renameLabel = stringResource(R.string.chat_rename)
    val compactLabel = stringResource(R.string.chat_compact)
    val deleteLabel = stringResource(R.string.chat_delete)
    val canCompact = session.state != "running" && session.state != "queued" && session.state != "waiting"
    LaunchedEffect(revealed, width, dragging) {
        if (!dragging) {
            val velocity = releaseVelocity
            releaseVelocity = 0f
            val target = if (revealed) width else 0f
            val spec = when {
                velocity != 0f -> Motion.settle()
                revealed -> Motion.enter<Float>(Motion.MEDIUM)
                else -> Motion.exit<Float>(Motion.MEDIUM)
            }
            animate(offset, target, velocity, spec) { value, _ -> offset = value }
        }
    }
    Box(
        Modifier.fillMaxWidth()
            .padding(horizontal = 8.dp)
            .clip(shape)
            .pointerInput(width, fling) {
                // Closed rows accept only a right swipe so a left swipe still closes the drawer;
                // revealed rows accept a left swipe anywhere on the row to fold the menu back.
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    val startRevealed = isRevealed
                    val drag = awaitChatDragStart(down) ?: return@awaitEachGesture
                    var distance = drag.horizontalOverSlop ?: return@awaitEachGesture
                    val swipingRight = distance > 0f
                    if (swipingRight == startRevealed) return@awaitEachGesture
                    drag.change.consume()
                    dragging = true
                    releaseVelocity = 0f
                    val startOffset = offset
                    offset = (startOffset + distance).coerceIn(0f, width)
                    val tracker = VelocityTracker()
                    tracker.addPosition(down.uptimeMillis, down.position)
                    tracker.addPosition(drag.change.uptimeMillis, drag.change.position)
                    try {
                        val finished = horizontalDrag(drag.change.id) { change ->
                            tracker.addPosition(change.uptimeMillis, change.position)
                            distance += change.positionChange().x
                            change.consume()
                            offset = (startOffset + distance).coerceIn(0f, width)
                        }
                        if (finished) {
                            val vx = tracker.calculateVelocity().x
                            releaseVelocity = vx
                            if (startRevealed && (offset <= width / 2f || vx <= -fling)) dismiss()
                            else if (!startRevealed && (offset >= width / 2f || vx >= fling)) show()
                        }
                    } finally {
                        dragging = false
                    }
                }
            },
    ) {
        if (showActions) {
            Row(Modifier.width(DrawerActionsWidth).align(Alignment.CenterStart)) {
                IconButton(onClick = rename, enabled = revealed) { Icon(Icons.Outlined.Edit, renameLabel) }
                IconButton(onClick = compact, enabled = revealed && canCompact) { Icon(Icons.Outlined.Compress, compactLabel) }
                IconButton(onClick = delete, enabled = revealed) { Icon(Icons.Outlined.Delete, deleteLabel) }
            }
        }
        Row(
            Modifier.fillMaxWidth()
                .graphicsLayer { translationX = offset }
                .clip(shape)
                .background(if (selected) colors.secondaryContainer else colors.surfaceContainerLow)
                .clickable(onClick = open)
                .semantics {
                    this.selected = selected
                    customActions = buildList {
                        add(CustomAccessibilityAction(renameLabel) { rename(); true })
                        if (canCompact) add(CustomAccessibilityAction(compactLabel) { compact(); true })
                        add(CustomAccessibilityAction(deleteLabel) { delete(); true })
                    }
                }
                .padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                session.title.ifEmpty { stringResource(R.string.chat_untitled) },
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.bodyLarge,
                modifier = Modifier.weight(1f),
            )
            SessionStatusLight(session.state, pulse)
        }
    }
}

/** Sessions by last activity: today, yesterday, the last 7 days and earlier (ui.md §3). */
private fun groupByDay(sessions: List<SessionSummary>): List<Pair<Int, List<SessionSummary>>> {
    val zone = ZoneId.systemDefault()
    val today = LocalDate.now(zone)
    return sessions.groupBy { session ->
        val day = Instant.ofEpochMilli(session.updatedMs).atZone(zone).toLocalDate()
        when (val days = ChronoUnit.DAYS.between(day, today)) {
            in Long.MIN_VALUE..0L -> R.string.group_today
            1L -> R.string.group_yesterday
            in 2L..6L -> R.string.group_week
            else -> R.string.group_earlier
        }
    }.toList().sortedBy { (group, _) -> GROUP_ORDER.indexOf(group) }
}

private val GROUP_ORDER = listOf(R.string.group_today, R.string.group_yesterday, R.string.group_week, R.string.group_earlier)

