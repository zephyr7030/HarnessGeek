package com.harnessgeek.app

import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerInputChange
import kotlin.math.abs
import kotlin.math.sign

internal enum class ChatSwipeDirection { Left, Right }
internal enum class ChatSwipePhase { Drag, Release, Cancel }

internal data class ChatSwipe(
    val direction: ChatSwipeDirection,
    val phase: ChatSwipePhase,
    val distance: Float,
)

internal data class ChatDragStart(
    val change: PointerInputChange,
    val horizontalOverSlop: Float?,
)

internal suspend fun AwaitPointerEventScope.awaitChatDragStart(
    down: PointerInputChange,
    pass: PointerEventPass = PointerEventPass.Main,
): ChatDragStart? {
    val slop = viewConfiguration.touchSlop
    while (true) {
        val event = awaitPointerEvent(pass)
        val change = event.changes.firstOrNull { it.id == down.id && it.pressed } ?: return null
        if (change.isConsumed) return null
        val delta = change.position - down.position
        val x = abs(delta.x)
        val y = abs(delta.y)
        if (maxOf(x, y) > slop) {
            // The dominant direction at touch slop owns the gesture until release.
            val horizontal = if (x > y) delta.x - delta.x.sign * slop else null
            return ChatDragStart(change, horizontal)
        }
        if (pass == PointerEventPass.Main) {
            awaitPointerEvent(PointerEventPass.Final)
            if (change.isConsumed) return null
        }
    }
}
