package com.harnessgeek.app

import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.animation.core.animate
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.horizontalDrag
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.DrawerDefaults
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.dismiss
import androidx.compose.ui.semantics.hideFromAccessibility
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

internal val ChatDrawerSwipeThreshold = 56.dp
@Stable
internal class ChatDrawerState(private val scope: CoroutineScope) {
    var reveal by mutableFloatStateOf(0f)
        private set
    var showing by mutableStateOf(false)
        private set
    private var animation: Job? = null
    private var pageDragging = false

    fun dragTo(fraction: Float) {
        animation?.cancel()
        reveal = fraction.coerceIn(0f, 1f)
        if (reveal > 0f) showing = true
    }

    /** Opens or closes from where the drawer is, carrying on from [velocity] (reveal per second). */
    fun settle(open: Boolean, velocity: Float = 0f): Job {
        animation?.cancel()
        pageDragging = false
        if (open) showing = true
        return scope.launch {
            val target = if (open) 1f else 0f
            if (reveal != target) {
                val spec = if (velocity == 0f) Motion.enter<Float>(Motion.MEDIUM) else Motion.settle()
                animate(reveal, target, velocity, spec) { value, _ -> reveal = value }
            }
            showing = open
        }.also { animation = it }
    }

    fun swipeFromPage(swipe: ChatSwipe, widthPx: Float, threshold: Float, fling: Float) {
        if (widthPx <= 0f) return
        when (swipe.phase) {
            ChatSwipePhase.Drag -> {
                pageDragging = true
                dragTo(swipe.distance / widthPx)
            }
            ChatSwipePhase.Release -> settle(swipe.completes(threshold, fling), swipe.velocity / widthPx)
            ChatSwipePhase.Cancel -> cancelPageSwipe()
        }
    }

    fun cancelPageSwipe() {
        if (pageDragging) settle(false)
    }

    fun snapClosed() {
        animation?.cancel()
        pageDragging = false
        reveal = 0f
        showing = false
    }
}

@Composable
internal fun ChatDrawerHost(
    state: ChatDrawerState,
    width: Dp,
    drawer: @Composable () -> Unit,
    content: @Composable () -> Unit,
) {
    val density = LocalDensity.current
    val widthPx = with(density) { width.toPx() }
    val threshold = with(density) { ChatDrawerSwipeThreshold.toPx() }
    val fling = with(density) { Motion.FlingVelocity.toPx() }
    val focusManager = LocalFocusManager.current
    val sheetFocus = remember { FocusRequester() }
    val closeDescription = stringResource(R.string.chat_close_history)
    val paneDescription = stringResource(R.string.chat_history)
    LaunchedEffect(state.showing) {
        if (state.showing) {
            focusManager.clearFocus(force = true)
            sheetFocus.requestFocus()
        } else {
            focusManager.clearFocus(force = true)
        }
    }
    PredictiveBackHandler(enabled = state.showing) { events ->
        val initialReveal = state.reveal
        try {
            events.collect { state.dragTo(initialReveal * (1f - it.progress)) }
            state.settle(false)
        } catch (cancelled: CancellationException) {
            state.settle(true)
            throw cancelled
        }
    }
    val closeSwipe = Modifier.pointerInput(state, state.showing, widthPx, threshold, fling) {
        if (!state.showing || widthPx <= 0f) return@pointerInput
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false)
            if (!state.showing) return@awaitEachGesture
            val drag = awaitChatDragStart(down) ?: return@awaitEachGesture
            var displacement = drag.horizontalOverSlop ?: return@awaitEachGesture
            if (displacement >= 0f) return@awaitEachGesture
            drag.change.consume()
            val origin = state.reveal
            state.dragTo(origin + displacement / widthPx)
            // A quick flick may move only once more: the speed counts from the touch.
            val tracker = VelocityTracker()
            tracker.addPosition(down.uptimeMillis, down.position)
            tracker.addPosition(drag.change.uptimeMillis, drag.change.position)
            val finished = horizontalDrag(drag.change.id) { change ->
                tracker.addPosition(change.uptimeMillis, change.position)
                displacement += change.positionChange().x
                change.consume()
                state.dragTo(origin + displacement / widthPx)
            }
            // A close is a swipe to the left: its speed and distance count leftwards.
            val close = ChatSwipe(ChatSwipeDirection.Left, ChatSwipePhase.Release, -displacement, -tracker.calculateVelocity().x)
            state.settle(!finished || !close.completes(threshold, fling), -close.velocity / widthPx)
        }
    }
    Box(Modifier.fillMaxSize().clipToBounds(), contentAlignment = AbsoluteAlignment.TopLeft) {
        Box(Modifier.fillMaxSize().semantics {
            if (state.showing) hideFromAccessibility()
        }) { content() }
        if (state.showing) {
            Box(
                Modifier.matchParentSize()
                    .graphicsLayer { alpha = state.reveal }
                    .background(DrawerDefaults.scrimColor)
                    .then(closeSwipe)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        role = Role.Button,
                    ) { state.settle(false) }
                    .semantics { contentDescription = closeDescription },
            )
        }
        // Composed while closed too, so a swipe shows the list on its first frame; the caller's
        // drawer stops its motion while hidden.
        ModalDrawerSheet(
            modifier = Modifier
                .absoluteOffset { IntOffset(((state.reveal - 1f) * widthPx).roundToInt(), 0) }
                .width(width)
                .fillMaxHeight()
                .imePadding()
                .then(closeSwipe)
                .focusRequester(sheetFocus)
                .focusable(enabled = state.showing)
                .semantics {
                    if (state.showing) {
                        paneTitle = paneDescription
                        dismiss { state.settle(false); true }
                    } else {
                        hideFromAccessibility()
                    }
                },
        ) { drawer() }
    }
}
