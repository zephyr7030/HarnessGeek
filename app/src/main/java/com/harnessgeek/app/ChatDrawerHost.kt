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
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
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
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

internal val ChatDrawerSwipeThreshold = 56.dp
@Stable
internal class ChatDrawerState(private val scope: CoroutineScope) {
    var reveal by mutableFloatStateOf(0f)
        private set
    var showing by mutableStateOf(false)
        private set
    /** True while the drawer is open, opening, or being dragged; false the instant a close starts. */
    var interactive by mutableStateOf(false)
        private set
    private var animation: Job? = null
    private var pageDragging = false

    fun dragTo(fraction: Float) {
        animation?.cancel()
        reveal = fraction.coerceIn(0f, 1f)
        if (reveal > 0f) {
            showing = true
            interactive = true
        }
    }

    /** Opens or closes from where the drawer is, carrying on from [velocity] (reveal per second). */
    fun settle(open: Boolean, velocity: Float = 0f): Job {
        animation?.cancel()
        pageDragging = false
        if (open) showing = true
        interactive = open
        return scope.launch {
            val target = if (open) 1f else 0f
            if (reveal != target) {
                val spec = when {
                    velocity != 0f -> Motion.settleFraction()
                    open -> Motion.enter<Float>(Motion.MEDIUM)
                    else -> Motion.exit<Float>(Motion.MEDIUM)
                }
                animate(reveal, target, velocity, spec) { value, _ -> reveal = value }
            }
            reveal = target
            showing = open
            interactive = open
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
        interactive = false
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
    LaunchedEffect(state.interactive) {
        if (state.interactive) {
            focusManager.clearFocus(force = true)
            sheetFocus.requestFocus()
        }
    }
    // Placed on the stationary outer Box (never on the translating ModalDrawerSheet) so
    // change.position / VelocityTracker stay in fixed window coordinates without feedback oscillation.
    // Child SwipeSessionRow runs first on PointerEventPass.Main and consumes left swipes when revealed.
    val closeSwipe = Modifier.pointerInput(state, widthPx, threshold, fling) {
        if (widthPx <= 0f) return@pointerInput
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false)
            if (!state.interactive) return@awaitEachGesture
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
    Box(
        Modifier.fillMaxSize().clipToBounds().then(closeSwipe),
        contentAlignment = AbsoluteAlignment.TopLeft,
    ) {
        Box(Modifier.fillMaxSize().semantics {
            if (state.interactive) hideFromAccessibility()
        }) { content() }
        if (state.showing) {
            // Once a close animation begins (interactive == false), stop blocking touches on the
            // chat page underneath so users can interact immediately without waiting for the tail.
            val scrimInteraction = if (state.interactive) {
                Modifier
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        role = Role.Button,
                    ) { state.settle(false) }
                    .semantics { contentDescription = closeDescription }
            } else {
                Modifier
            }
            Box(
                Modifier.matchParentSize()
                    .graphicsLayer { alpha = state.reveal }
                    .background(DrawerDefaults.scrimColor)
                    .then(scrimInteraction),
            )
        }
        // Composed while closed too, so a swipe shows the list on its first frame; the caller's
        // drawer stops its motion while hidden.
        ModalDrawerSheet(
            modifier = Modifier
                .graphicsLayer { translationX = (state.reveal - 1f) * widthPx }
                .width(width)
                .fillMaxHeight()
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
    // Registered after content() so an open drawer always takes Back priority over in-page editors.
    PredictiveBackHandler(enabled = state.interactive) { events ->
        val initialReveal = state.reveal
        try {
            events.collect { state.dragTo(initialReveal * (1f - it.progress)) }
            state.settle(false)
        } catch (cancelled: CancellationException) {
            if (state.interactive) state.settle(true)
            throw cancelled
        }
    }
}
