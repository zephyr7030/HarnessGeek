package com.harnessgeek.app

import android.animation.ObjectAnimator
import android.animation.ValueAnimator
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.RuntimeShader
import android.graphics.drawable.GradientDrawable
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.text.TextUtils
import android.util.Log
import android.util.TypedValue
import android.view.Choreographer
import android.view.Gravity
import android.view.MotionEvent
import android.view.RoundedCorner
import android.view.View
import android.view.ViewConfiguration
import android.view.WindowManager
import android.view.animation.LinearInterpolator
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.coroutines.resume
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.put

/**
 * Active screen-operation foreground overlay (docs/ui.md §2.4):
 * - Layer 1: full-screen non-touchable AGSL RuntimeShader edge glow synced to Choreographer (60/120Hz).
 * - Layer 2: compact top capsule pill with breathing status dot, task/step label, 1-tap Stop button,
 *   tap-to-open-chat, and horizontal drag to tuck to the left or right screen edge.
 *
 * Automatically hides while HarnessGeek itself is foreground, hides cleanly for 2 VSync frames during
 * `visual.observe` screenshots, and tears down immediately on turn end or daemon disconnect.
 */
internal class ScreenOverlay(
    private val context: Context,
    private val onStopSession: (sessionId: String) -> Unit,
) {
    private data class RemoteState(
        val sessionId: String?,
        val title: String,
        val stepAction: String,
    )

    private val mainHandler = Handler(Looper.getMainLooper())
    private val windowManager = context.getSystemService(WindowManager::class.java)

    private var remoteState: RemoteState? = null
    private var appForeground: Boolean = false
    private var captureHidden: Boolean = false
    private var stoppingSessionId: String? = null
    private var tuckedSide: Int = 0 // -1 left, 0 top-center, +1 right

    private var glowView: EdgeGlowView? = null
    private var pillView: TaskPillView? = null
    private var pillParams: WindowManager.LayoutParams? = null

    fun onEvent(payload: JsonObject) {
        val next = parseRemoteState(payload)
        mainHandler.post {
            remoteState = next
            if (next == null) {
                stoppingSessionId = null
                tuckedSide = 0
            } else if (next.sessionId != stoppingSessionId) {
                stoppingSessionId = null
            }
            reconcile()
        }
    }

    fun setAppForeground(foreground: Boolean) {
        mainHandler.post {
            if (appForeground == foreground) return@post
            appForeground = foreground
            reconcile()
        }
    }

    fun onDisconnected() {
        mainHandler.post {
            remoteState = null
            captureHidden = false
            stoppingSessionId = null
            tuckedSide = 0
            detachImmediate()
        }
    }

    /** Handles daemon reverse requests on the main thread (`screen_overlay.update` and `capture_hide`). */
    suspend fun handleReverse(operation: String, payload: JsonObject): JsonObject = when (operation) {
        UPDATE_OPERATION -> {
            remoteState = parseRemoteState(payload)
            if (remoteState == null) {
                stoppingSessionId = null
                tuckedSide = 0
            }
            reconcile()
            buildJsonObject { put("ok", true) }
        }
        CAPTURE_HIDE_OPERATION -> {
            val hidden = (payload["hidden"] as? JsonPrimitive)?.booleanOrNull == true
            captureHidden = hidden
            applyCaptureVisibility()
            if (hidden && (glowView != null || pillView != null)) {
                // Wait two vsync frames so SurfaceFlinger commits the clean frame before screencap.
                awaitNextFrame()
                awaitNextFrame()
            }
            buildJsonObject { put("ok", true) }
        }
        else -> frontendError("UNSUPPORTED", "unknown screen overlay operation")
    }

    private fun parseRemoteState(payload: JsonObject): RemoteState? {
        val active = (payload["active"] as? JsonPrimitive)?.booleanOrNull == true
        if (!active) return null
        val sessionId = (payload["session_id"] as? JsonPrimitive)?.contentOrNull?.takeIf(::isSessionId)
        val title = (payload["title"] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()
        val stepAction = (payload["step_action"] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()
        return RemoteState(sessionId = sessionId, title = title, stepAction = stepAction)
    }

    private fun reconcile() {
        val state = remoteState
        val shouldShow = state != null && !appForeground && Settings.canDrawOverlays(context)
        if (!shouldShow) {
            fadeOutAndDetach()
            return
        }
        ensureAttached()
        val isStopping = state.sessionId != null && state.sessionId == stoppingSessionId
        val label = formatLabel(state, isStopping)
        pillView?.update(
            label = label,
            canStop = state.sessionId != null && !isStopping,
            tuckedSide = tuckedSide,
            dark = isNightMode(),
        )
        glowView?.fadeIn()
        applyCaptureVisibility()
    }

    private fun ensureAttached() {
        if (glowView == null) {
            val glow = EdgeGlowView(context) {
                // Callback after fade-out completes.
                if (remoteState == null || appForeground) {
                    detachImmediate()
                }
            }
            val glowParams = WindowManager.LayoutParams(
                WindowManager.LayoutParams.MATCH_PARENT,
                WindowManager.LayoutParams.MATCH_PARENT,
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                    WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                    WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
                PixelFormat.TRANSLUCENT,
            ).apply {
                title = GLOW_WINDOW_TITLE
                fitInsetsTypes = 0
                layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
            runCatching {
                windowManager.addView(glow, glowParams)
                glowView = glow
            }.onFailure { Log.w(TAG, "Cannot attach edge glow overlay", it) }
        }
        if (pillView == null) {
            val pill = TaskPillView(
                context = context,
                onTapBody = { openActiveChat() },
                onTapStop = { stopActiveSession() },
                onDragDelta = { dx -> offsetPillX(dx) },
                onDragRelease = { totalDx -> finishPillDrag(totalDx) },
                onUntuck = {
                    tuckedSide = 0
                    repositionPill()
                    reconcile()
                },
            )
            val params = WindowManager.LayoutParams(
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
                PixelFormat.TRANSLUCENT,
            ).apply {
                title = PILL_WINDOW_TITLE
                gravity = Gravity.TOP or Gravity.CENTER_HORIZONTAL
                x = 0
                y = topInsetPx() + dp(8f)
                layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
            runCatching {
                windowManager.addView(pill, params)
                pillView = pill
                pillParams = params
            }.onFailure { Log.w(TAG, "Cannot attach task pill overlay", it) }
        }
    }

    private fun applyCaptureVisibility() {
        val vis = if (captureHidden) View.INVISIBLE else View.VISIBLE
        glowView?.visibility = vis
        pillView?.visibility = vis
    }

    private fun fadeOutAndDetach() {
        val glow = glowView
        if (glow == null) {
            detachImmediate()
            return
        }
        pillView?.let { pill ->
            runCatching { windowManager.removeViewImmediate(pill) }
            pill.stopPulse()
        }
        pillView = null
        pillParams = null
        if (!ValueAnimator.areAnimatorsEnabled() || captureHidden) {
            detachImmediate()
        } else {
            glow.fadeOut()
        }
    }

    private fun detachImmediate() {
        pillView?.let { pill ->
            pill.stopPulse()
            runCatching { windowManager.removeViewImmediate(pill) }
        }
        pillView = null
        pillParams = null
        glowView?.let { glow ->
            glow.stopAnimation()
            runCatching { windowManager.removeViewImmediate(glow) }
        }
        glowView = null
    }

    private fun offsetPillX(dx: Int) {
        val pill = pillView ?: return
        val params = pillParams ?: return
        if (tuckedSide != 0) return
        params.x = dx
        runCatching { windowManager.updateViewLayout(pill, params) }
    }

    private fun finishPillDrag(totalDx: Int) {
        val threshold = dp(48f)
        tuckedSide = when {
            totalDx <= -threshold -> -1
            totalDx >= threshold -> 1
            else -> 0
        }
        repositionPill()
        reconcile()
    }

    private fun repositionPill() {
        val pill = pillView ?: return
        val params = pillParams ?: return
        params.gravity = when (tuckedSide) {
            -1 -> Gravity.TOP or Gravity.START
            1 -> Gravity.TOP or Gravity.END
            else -> Gravity.TOP or Gravity.CENTER_HORIZONTAL
        }
        params.x = 0
        params.y = topInsetPx() + dp(8f)
        runCatching { windowManager.updateViewLayout(pill, params) }
    }

    private fun stopActiveSession() {
        val sessionId = remoteState?.sessionId ?: return
        if (stoppingSessionId == sessionId) return
        stoppingSessionId = sessionId
        reconcile()
        onStopSession(sessionId)
    }

    private fun openActiveChat() {
        val sessionId = remoteState?.sessionId
        val intent = if (sessionId != null) {
            SessionNotificationLink.intent(context, sessionId)
        } else {
            Intent(context, MainActivity::class.java)
        }.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        runCatching { context.startActivity(intent) }
    }

    private fun formatLabel(state: RemoteState, stopping: Boolean): String {
        val stepText = if (stopping) {
            context.getString(R.string.overlay_stopping)
        } else {
            val resId = when (state.stepAction) {
                "observe" -> R.string.overlay_step_observe
                "tap" -> R.string.overlay_step_tap
                "long_press" -> R.string.overlay_step_long_press
                "swipe" -> R.string.overlay_step_swipe
                "text" -> R.string.overlay_step_text
                "key" -> R.string.overlay_step_key
                "view" -> R.string.overlay_step_view
                "thinking" -> R.string.overlay_step_thinking
                "returning" -> R.string.overlay_step_returning
                else -> R.string.overlay_step_operating
            }
            context.getString(resId)
        }
        val cleanTitle = state.title
            .takeIf { it.isNotEmpty() && it != context.getString(R.string.chat_untitled) }
            ?.let { if (it.length > 14) "${it.take(13)}…" else it }
        return if (cleanTitle != null && !stopping) "$cleanTitle · $stepText" else stepText
    }

    private fun isNightMode(): Boolean =
        (context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES

    private fun topInsetPx(): Int {
        val metrics = windowManager.currentWindowMetrics
        val insets = metrics.windowInsets.getInsetsIgnoringVisibility(
            android.view.WindowInsets.Type.statusBars() or android.view.WindowInsets.Type.displayCutout()
        )
        return insets.top.coerceAtLeast(dp(24f))
    }

    private fun dp(value: Float): Int =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, value, context.resources.displayMetrics).roundToInt()

    private suspend fun awaitNextFrame() = suspendCancellableCoroutine { cont ->
        val callback = Choreographer.FrameCallback {
            if (cont.isActive) cont.resume(Unit)
        }
        Choreographer.getInstance().postFrameCallback(callback)
        cont.invokeOnCancellation { Choreographer.getInstance().removeFrameCallback(callback) }
    }

    companion object {
        const val EVENT_NAME = "screen_overlay"
        const val UPDATE_OPERATION = "screen_overlay.update"
        const val CAPTURE_HIDE_OPERATION = "screen_overlay.capture_hide"
        private const val GLOW_WINDOW_TITLE = "HarnessGeekScreenOverlay"
        private const val PILL_WINDOW_TITLE = "HarnessGeekScreenOverlayPill"
        private const val TAG = "HarnessGeekOverlay"
    }
}

/**
 * Full-screen hardware-accelerated AGSL RuntimeShader edge glow (Android 13+ / minSdk 33).
 * Follows real display rounded corners and Choreographer timestamps for fluid 60/120Hz motion,
 * degrading to a static subtle edge border when system animations are disabled.
 */
private class EdgeGlowView(
    context: Context,
    private val onFadedOut: () -> Unit,
) : View(context), Choreographer.FrameCallback {
    private val shader = RuntimeShader(AGSL_EDGE_GLOW)
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply { this.shader = this@EdgeGlowView.shader }
    private val thicknessPx = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, 18f, resources.displayMetrics)
    private val defaultCornerPx = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, 28f, resources.displayMetrics)

    private var startNanos: Long = 0L
    private var lastNanos: Long = 0L
    private var fadeAlpha: Float = 0f
    private var targetAlpha: Float = 1f
    private var running: Boolean = false

    init {
        isClickable = false
        isFocusable = false
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    fun fadeIn() {
        targetAlpha = 1f
        if (!ValueAnimator.areAnimatorsEnabled()) {
            fadeAlpha = 1f
            stopAnimation()
            invalidate()
            return
        }
        if (!running) {
            running = true
            startNanos = 0L
            lastNanos = 0L
            Choreographer.getInstance().postFrameCallback(this)
        }
    }

    fun fadeOut() {
        targetAlpha = 0f
        if (!ValueAnimator.areAnimatorsEnabled()) {
            fadeAlpha = 0f
            stopAnimation()
            onFadedOut()
            return
        }
        if (!running) {
            running = true
            lastNanos = 0L
            Choreographer.getInstance().postFrameCallback(this)
        }
    }

    fun stopAnimation() {
        running = false
        Choreographer.getInstance().removeFrameCallback(this)
    }

    override fun onDetachedFromWindow() {
        stopAnimation()
        super.onDetachedFromWindow()
    }

    override fun doFrame(frameTimeNanos: Long) {
        if (!running) return
        if (startNanos == 0L) startNanos = frameTimeNanos
        val dtSec = if (lastNanos == 0L) 0.016f else ((frameTimeNanos - lastNanos) / 1_000_000_000f).coerceIn(0f, 0.05f)
        lastNanos = frameTimeNanos

        if (fadeAlpha < targetAlpha) {
            fadeAlpha = (fadeAlpha + dtSec / FADE_IN_SEC).coerceAtMost(targetAlpha)
        } else if (fadeAlpha > targetAlpha) {
            fadeAlpha = (fadeAlpha - dtSec / FADE_OUT_SEC).coerceAtLeast(targetAlpha)
        }

        invalidate()
        if (targetAlpha == 0f && fadeAlpha <= 0.001f) {
            running = false
            onFadedOut()
            return
        }
        Choreographer.getInstance().postFrameCallback(this)
    }

    override fun onDraw(canvas: Canvas) {
        if (width <= 0 || height <= 0 || fadeAlpha <= 0.001f) return
        val elapsedSec = if (startNanos == 0L || !ValueAnimator.areAnimatorsEnabled()) {
            0f
        } else {
            ((lastNanos - startNanos) / 1_000_000_000.0 % 600.0).toFloat()
        }
        val cornerRadius = rootWindowInsets
            ?.getRoundedCorner(RoundedCorner.POSITION_TOP_LEFT)
            ?.radius
            ?.toFloat()
            ?.takeIf { it > 0f }
            ?: defaultCornerPx

        shader.setFloatUniform("uSize", width.toFloat(), height.toFloat())
        shader.setFloatUniform("uTime", elapsedSec)
        shader.setFloatUniform("uCornerRadius", cornerRadius)
        shader.setFloatUniform("uThickness", thicknessPx)
        shader.setFloatUniform("uAlpha", MAX_OPACITY * fadeAlpha)
        canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), paint)
    }

    private companion object {
        const val MAX_OPACITY = 0.72f
        const val FADE_IN_SEC = 0.22f
        const val FADE_OUT_SEC = 0.16f

        const val AGSL_EDGE_GLOW = """
            uniform float2 uSize;
            uniform float uTime;
            uniform float uCornerRadius;
            uniform float uThickness;
            uniform float uAlpha;

            float sdRoundedBox(float2 p, float2 b, float r) {
                float2 q = abs(p) - b + float2(r);
                return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
            }

            half4 main(float2 fragCoord) {
                float2 halfSize = uSize * 0.5;
                float2 p = fragCoord - halfSize;
                float d = sdRoundedBox(p, halfSize, uCornerRadius);
                float inward = max(0.0, -d);

                float rim = exp(-inward / max(uThickness * 0.16, 1.0));
                float glow = exp(-inward / max(uThickness, 1.0));
                float edgeMask = clamp(rim * 0.85 + glow * 0.55, 0.0, 1.0);
                edgeMask *= smoothstep(uThickness * 3.0, 0.0, inward);

                float angle = atan(p.y, p.x);
                float wave1 = 0.5 + 0.5 * sin(angle * 2.0 - uTime * 2.1);
                float wave2 = 0.5 + 0.5 * sin(angle * 3.0 + uTime * 1.4 + 1.8);
                float pulse = 0.78 + 0.22 * sin(angle - uTime * 3.0);

                half3 cobalt = half3(0.145, 0.388, 0.922);
                half3 cyan   = half3(0.220, 0.741, 0.973);
                half3 indigo = half3(0.388, 0.400, 0.945);
                half3 color = mix(cobalt, cyan, half(wave1));
                color = mix(color, indigo, half(wave2 * 0.45));

                float a = edgeMask * pulse * uAlpha;
                return half4(color * half(a), half(a));
            }
        """
    }
}

/**
 * Compact top status capsule with breathing dot, single-line task/step label, 1-tap Stop button,
 * and horizontal drag-to-tuck. Built with lightweight Android Views to avoid ComposeView window
 * recomposer overhead inside a WindowManager overlay.
 */
private class TaskPillView(
    context: Context,
    private val onTapBody: () -> Unit,
    private val onTapStop: () -> Unit,
    private val onDragDelta: (Int) -> Unit,
    private val onDragRelease: (Int) -> Unit,
    private val onUntuck: () -> Unit,
) : LinearLayout(context) {
    private val touchSlop = ViewConfiguration.get(context).scaledTouchSlop
    private val dotView: View
    private val labelView: TextView
    private val stopButton: FrameLayout
    private val stopIcon: View
    private val backgroundDrawable = GradientDrawable()
    private val dotDrawable = GradientDrawable().apply { shape = GradientDrawable.OVAL }
    private val stopBgDrawable = GradientDrawable().apply { shape = GradientDrawable.OVAL }
    private val stopSquareDrawable = GradientDrawable()
    private var pulseAnimator: ObjectAnimator? = null

    private var tuckedSide = 0
    private var downRawX = 0f
    private var dragging = false

    init {
        orientation = HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        elevation = dpF(6f)
        background = backgroundDrawable
        contentDescription = context.getString(R.string.overlay_open_chat)

        dotView = View(context).apply {
            background = dotDrawable
            layoutParams = LayoutParams(dp(8f), dp(8f)).apply { marginEnd = dp(8f) }
        }
        addView(dotView)

        labelView = TextView(context).apply {
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            typeface = android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL)
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            maxWidth = dp(200f)
            layoutParams = LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT).apply {
                marginEnd = dp(8f)
            }
        }
        addView(labelView)

        stopIcon = View(context).apply {
            background = stopSquareDrawable
            layoutParams = FrameLayout.LayoutParams(dp(10f), dp(10f), Gravity.CENTER)
        }
        stopButton = FrameLayout(context).apply {
            background = stopBgDrawable
            contentDescription = context.getString(R.string.chat_stop)
            isClickable = true
            isFocusable = false
            layoutParams = LayoutParams(dp(28f), dp(28f))
            addView(stopIcon)
            setOnClickListener { onTapStop() }
        }
        addView(stopButton)

        setPadding(dp(12f), dp(5f), dp(5f), dp(5f))
        minimumHeight = dp(38f)
    }

    fun update(label: String, canStop: Boolean, tuckedSide: Int, dark: Boolean) {
        this.tuckedSide = tuckedSide
        val bgColor = if (dark) Color.parseColor("#EB131A26") else Color.parseColor("#F2F8FAFC")
        val strokeColor = if (dark) Color.parseColor("#33FFFFFF") else Color.parseColor("#240F172A")
        val textColor = if (dark) Color.parseColor("#F1F5F9") else Color.parseColor("#0F172A")
        val dotColor = if (dark) Color.parseColor("#38BDF8") else Color.parseColor("#2563EB")
        val stopBg = if (dark) Color.parseColor("#38EF4444") else Color.parseColor("#1FEF4444")
        val stopFg = if (dark) Color.parseColor("#FCA5A5") else Color.parseColor("#DC2626")

        backgroundDrawable.setColor(bgColor)
        backgroundDrawable.setStroke(dp(1f).coerceAtLeast(1), strokeColor)
        val radius = dpF(19f)
        backgroundDrawable.cornerRadii = when (tuckedSide) {
            -1 -> floatArrayOf(0f, 0f, radius, radius, radius, radius, 0f, 0f)
            1 -> floatArrayOf(radius, radius, 0f, 0f, 0f, 0f, radius, radius)
            else -> floatArrayOf(radius, radius, radius, radius, radius, radius, radius, radius)
        }

        dotDrawable.setColor(dotColor)
        labelView.setTextColor(textColor)
        labelView.text = label
        stopBgDrawable.setColor(stopBg)
        stopSquareDrawable.setColor(stopFg)
        stopSquareDrawable.cornerRadius = dpF(2.5f)

        val tucked = tuckedSide != 0
        labelView.visibility = if (tucked) GONE else VISIBLE
        stopButton.visibility = if (tucked || !canStop) GONE else VISIBLE
        (dotView.layoutParams as LayoutParams).marginEnd = if (tucked) 0 else dp(8f)
        if (tucked) {
            setPadding(dp(11f), dp(11f), dp(11f), dp(11f))
            contentDescription = context.getString(R.string.overlay_tuck_expand)
        } else {
            val endPad = if (canStop) dp(5f) else dp(12f)
            setPadding(dp(12f), dp(5f), endPad, dp(5f))
            contentDescription = context.getString(R.string.overlay_open_chat)
        }
        updatePulse()
    }

    private fun updatePulse() {
        if (!ValueAnimator.areAnimatorsEnabled()) {
            stopPulse()
            dotView.alpha = 1f
            return
        }
        if (pulseAnimator == null) {
            pulseAnimator = ObjectAnimator.ofFloat(dotView, View.ALPHA, 1f, 0.35f, 1f).apply {
                duration = 1_400L
                repeatCount = ValueAnimator.INFINITE
                interpolator = LinearInterpolator()
                start()
            }
        }
    }

    fun stopPulse() {
        pulseAnimator?.cancel()
        pulseAnimator = null
    }

    override fun onDetachedFromWindow() {
        stopPulse()
        super.onDetachedFromWindow()
    }

    override fun performClick(): Boolean {
        super.performClick()
        if (tuckedSide != 0) onUntuck() else onTapBody()
        return true
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                downRawX = event.rawX
                dragging = false
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                if (tuckedSide == 0) {
                    val dx = event.rawX - downRawX
                    if (!dragging && abs(dx) > touchSlop) {
                        dragging = true
                    }
                    if (dragging) {
                        onDragDelta(dx.roundToInt())
                        return true
                    }
                }
                return true
            }
            MotionEvent.ACTION_UP -> {
                if (dragging) {
                    val totalDx = (event.rawX - downRawX).roundToInt()
                    dragging = false
                    onDragRelease(totalDx)
                } else {
                    performClick()
                }
                return true
            }
            MotionEvent.ACTION_CANCEL -> {
                if (dragging) {
                    dragging = false
                    onDragRelease(0)
                }
                return true
            }
        }
        return super.onTouchEvent(event)
    }

    private fun dp(value: Float): Int = dpF(value).roundToInt()
    private fun dpF(value: Float): Float =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, value, resources.displayMetrics)
}
