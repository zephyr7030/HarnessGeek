package com.harnessgeek.app

import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.SpringSpec
import androidx.compose.animation.core.TweenSpec
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.ui.unit.dp

/**
 * The one motion spec (ui.md §1), with the same values as the chat page's `--hg-motion-*`
 * variables. Compose scales every duration by the system animator scale, so turning animations off
 * finishes these at once.
 */
internal object Motion {
    /** A small change: an icon swap, a fade. */
    const val SHORT = 150

    /** Opening or closing in place; a sheet or a menu coming or going. */
    const val MEDIUM = 250

    /** A whole page coming or going. */
    const val LONG = 350

    private val EmphasizedDecelerate = CubicBezierEasing(0.05f, 0.7f, 0.1f, 1f)
    private val EmphasizedAccelerate = CubicBezierEasing(0.3f, 0f, 0.8f, 0.15f)
    private val Standard = CubicBezierEasing(0.2f, 0f, 0f, 1f)

    /** Something arriving: it slows into place. */
    fun <T> enter(millis: Int): TweenSpec<T> = tween(millis, easing = EmphasizedDecelerate)

    /** Something leaving: about a third quicker than it came, speeding away. */
    fun <T> exit(millis: Int): TweenSpec<T> = tween(millis * 7 / 10, easing = EmphasizedAccelerate)

    /** A change in place. */
    fun <T> standard(millis: Int): TweenSpec<T> = tween(millis, easing = Standard)

    /** What a finger let go finishes with in pixels, carrying on from the finger's speed. */
    fun settle(visibilityThreshold: Float = 0.5f): SpringSpec<Float> = spring(
        dampingRatio = Spring.DampingRatioNoBouncy,
        stiffness = Spring.StiffnessMedium,
        visibilityThreshold = visibilityThreshold,
    )

    /**
     * Same spring for normalized 0..1 fractions: StiffnessMedium finishes in ~180-210ms instead of
     * a 600ms invisible tail, while 0.002f (~2px on a 960px drawer) avoids any visible end snap.
     */
    fun settleFraction(visibilityThreshold: Float = 0.002f): SpringSpec<Float> = spring(
        dampingRatio = Spring.DampingRatioNoBouncy,
        stiffness = Spring.StiffnessMedium,
        visibilityThreshold = visibilityThreshold,
    )

    /** A release at least this fast (per second) decides a swipe by its direction alone, as Material's drawer does. */
    val FlingVelocity = 400.dp
}
