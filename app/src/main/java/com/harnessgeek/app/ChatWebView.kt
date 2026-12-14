package com.harnessgeek.app

import android.annotation.SuppressLint
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.net.Uri
import android.util.Log
import android.view.View
import android.view.ViewGroup
import android.webkit.ConsoleMessage
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.core.view.isVisible
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.webkit.JavaScriptReplyProxy
import androidx.webkit.WebViewAssetLoader
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.io.ByteArrayInputStream
import java.util.Locale
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonObject

private const val TAG = "ChatWebView"

internal class WebChatBridgeSession {
    private var replyProxy: JavaScriptReplyProxy? = null

    fun attach(proxy: JavaScriptReplyProxy, initialMessages: List<JsonObject>) {
        replyProxy = proxy
        for (message in initialMessages) {
            proxy.postMessage(message.toString())
        }
    }

    fun detach() {
        replyProxy = null
    }

    fun send(message: JsonObject) {
        replyProxy?.postMessage(message.toString())
    }

    val isReady: Boolean get() = replyProxy != null
}

private fun Color.toCssHex(): String = String.format(Locale.US, "#%06X", toArgb() and 0xFFFFFF)

internal fun themeStyleMessage(
    dark: Boolean,
    scheme: ColorScheme,
    localeTag: String,
    touchSlopPx: Float,
    reducedMotion: Boolean,
    strings: JsonObject,
): JsonObject = WebBridgeMessages.style(
    strings = strings,
    dark = dark,
    reducedMotion = reducedMotion,
    colors = mapOf(
        "primary" to scheme.primary.toCssHex(),
        "on_primary" to scheme.onPrimary.toCssHex(),
        "primary_container" to scheme.primaryContainer.toCssHex(),
        "on_primary_container" to scheme.onPrimaryContainer.toCssHex(),
        "secondary" to scheme.secondary.toCssHex(),
        "on_secondary" to scheme.onSecondary.toCssHex(),
        "secondary_container" to scheme.secondaryContainer.toCssHex(),
        "on_secondary_container" to scheme.onSecondaryContainer.toCssHex(),
        "tertiary" to scheme.tertiary.toCssHex(),
        "on_tertiary" to scheme.onTertiary.toCssHex(),
        "tertiary_container" to scheme.tertiaryContainer.toCssHex(),
        "on_tertiary_container" to scheme.onTertiaryContainer.toCssHex(),
        "background" to scheme.background.toCssHex(),
        "on_background" to scheme.onBackground.toCssHex(),
        "surface" to scheme.surface.toCssHex(),
        "on_surface" to scheme.onSurface.toCssHex(),
        "surface_variant" to scheme.surfaceVariant.toCssHex(),
        "on_surface_variant" to scheme.onSurfaceVariant.toCssHex(),
        "outline" to scheme.outline.toCssHex(),
        "outline_variant" to scheme.outlineVariant.toCssHex(),
        "surface_container_lowest" to scheme.surfaceContainerLowest.toCssHex(),
        "surface_container_low" to scheme.surfaceContainerLow.toCssHex(),
        "surface_container" to scheme.surfaceContainer.toCssHex(),
        "surface_container_high" to scheme.surfaceContainerHigh.toCssHex(),
        "surface_container_highest" to scheme.surfaceContainerHighest.toCssHex(),
        "error" to scheme.error.toCssHex(),
        "on_error" to scheme.onError.toCssHex(),
        "error_container" to scheme.errorContainer.toCssHex(),
        "on_error_container" to scheme.onErrorContainer.toCssHex(),
    ),
    locale = localeTag,
    touchSlopPx = touchSlopPx,
)

/**
 * Shows or hides the page. A hidden WebView is also paused: otherwise a frame it never gets to
 * draw keeps it asking for every vsync, about 5% of a core on the empty conversation (HANDOFF
 * §3.8). Pausing leaves JavaScript running, so the page still takes the App's messages.
 */
private fun showPage(webView: WebView, visible: Boolean) {
    webView.visibility = if (visible) View.VISIBLE else View.INVISIBLE
    if (visible) webView.onResume() else webView.onPause()
}

private fun emptyResponse(code: Int, reason: String): WebResourceResponse =
    WebResourceResponse("text/plain", "utf-8", code, reason, emptyMap(), ByteArrayInputStream(ByteArray(0)))

@SuppressLint("SetJavaScriptEnabled")
@Composable
internal fun ChatWebView(
    viewModel: ChatViewModel,
    bottomInsetCssPx: () -> Float,
    topInsetCssPx: () -> Float,
    visible: Boolean,
    onNavigationSwipe: (ChatSwipe) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val scheme = MaterialTheme.colorScheme
    val dark = androidx.compose.foundation.isSystemInDarkTheme()
    val density = LocalDensity.current
    val touchSlopPx = LocalViewConfiguration.current.touchSlop / density.density
    val configuration = LocalConfiguration.current
    val localeTag = configuration.locales[0]?.toLanguageTag() ?: "en"
    val resources = LocalResources.current
    val strings = remember(resources, configuration) { pageStrings(resources) }

    val currentStyle by rememberUpdatedState(themeStyleMessage(dark, scheme, localeTag, touchSlopPx, animationsOff(), strings))
    val readBottomPx by rememberUpdatedState(bottomInsetCssPx)
    val readTopPx by rememberUpdatedState(topInsetCssPx)
    val dispatchNavigationSwipe by rememberUpdatedState(onNavigationSwipe)

    var reloadToken by remember { mutableIntStateOf(0) }
    var renderError by remember { mutableStateOf<String?>(null) }

    val bridge = remember(reloadToken) { WebChatBridgeSession() }
    val errorDefault = stringResource(R.string.chat_web_error)
    val noModelText = noModelTexts()

    LaunchedEffect(bridge, currentStyle) {
        if (bridge.isReady) bridge.send(currentStyle)
    }

    LaunchedEffect(bridge) {
        snapshotFlow { readTopPx() to readBottomPx() }
            .distinctUntilChanged()
            .collect { (topPx, bottomPx) ->
                if (bridge.isReady) bridge.send(WebBridgeMessages.insets(topPx, bottomPx))
            }
    }

    LaunchedEffect(bridge) {
        viewModel.webEvents.collect { event ->
            bridge.send(event)
        }
    }

    Box(modifier.fillMaxSize()) {
        key(reloadToken) {
            val webViewRef = remember { mutableStateOf<WebView?>(null) }
            val assetsHandler = remember(context) { WebViewAssetLoader.AssetsPathHandler(context) }

            DisposableEffect(Unit) {
                onDispose {
                    viewModel.stopTaskWatches()
                    bridge.detach()
                    webViewRef.value?.let { wv ->
                        wv.stopLoading()
                        wv.destroy()
                    }
                    webViewRef.value = null
                }
            }

            AndroidView(
                modifier = Modifier.fillMaxSize().pointerInput(visible) {
                    if (!visible) return@pointerInput
                    awaitEachGesture {
                        awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                        // Only the DOM can tell which element was hit and which scroll container owns it.
                        webViewRef.value?.parent?.requestDisallowInterceptTouchEvent(true)
                    }
                },
                factory = { ctx ->
                    if ((ctx.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
                        WebView.setWebContentsDebuggingEnabled(true)
                    }
                    val webView = WebView(ctx).apply {
                        layoutParams = ViewGroup.LayoutParams(
                            ViewGroup.LayoutParams.MATCH_PARENT,
                            ViewGroup.LayoutParams.MATCH_PARENT,
                        )
                        setBackgroundColor(scheme.background.toArgb())
                        overScrollMode = View.OVER_SCROLL_IF_CONTENT_SCROLLS
                        isVerticalScrollBarEnabled = true
                        isHorizontalScrollBarEnabled = false
                        settings.apply {
                            javaScriptEnabled = true
                            domStorageEnabled = false
                            allowFileAccess = false
                            allowContentAccess = false
                            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
                            setSupportZoom(false)
                            // The system font size scales every text on the page, px sizes included.
                            textZoom = (density.fontScale * 100).roundToInt()
                            builtInZoomControls = false
                            displayZoomControls = false
                        }
                        webChromeClient = object : WebChromeClient() {
                            override fun onConsoleMessage(consoleMessage: ConsoleMessage): Boolean {
                                if (consoleMessage.messageLevel() == ConsoleMessage.MessageLevel.ERROR) {
                                    Log.e(
                                        TAG,
                                        "JS error ${consoleMessage.sourceId()}:${consoleMessage.lineNumber()}: ${consoleMessage.message()}",
                                    )
                                }
                                return true
                            }
                        }
                        webViewClient = object : WebViewClient() {
                            override fun shouldInterceptRequest(
                                view: WebView,
                                request: WebResourceRequest,
                            ): WebResourceResponse {
                                val url = request.url
                                return when (val route = routeChatUrl(url.scheme, url.host, url.encodedPath)) {
                                    is ChatWebRoute.Asset -> {
                                        assetsHandler.handle("chat/${route.relativePath}")
                                            ?: emptyResponse(404, "Not Found")
                                    }
                                    is ChatWebRoute.SessionImage -> {
                                        when (val result = runBlocking {
                                            viewModel.readSessionImage(route.sessionId, route.seq, route.index)
                                        }) {
                                            is SessionImageBytes.Ready -> WebResourceResponse(
                                                detectImageMimeType(result.bytes),
                                                null,
                                                200,
                                                "OK",
                                                mapOf("Cache-Control" to "no-store"),
                                                ByteArrayInputStream(result.bytes),
                                            )
                                            SessionImageBytes.NotFound -> emptyResponse(404, "Not Found")
                                            is SessionImageBytes.Unavailable -> emptyResponse(503, "Unavailable")
                                        }
                                    }
                                    ChatWebRoute.Blocked -> emptyResponse(403, "Blocked")
                                }
                            }

                            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                                val url = request.url
                                val route = routeChatUrl(url.scheme, url.host, url.encodedPath)
                                if (route is ChatWebRoute.Asset && route.relativePath == "index.html") {
                                    return false
                                }
                                openExternalUri(ctx, url)
                                return true
                            }

                            override fun onReceivedError(
                                view: WebView,
                                request: WebResourceRequest,
                                error: WebResourceError,
                            ) {
                                if (request.isForMainFrame) {
                                    renderError = error.description?.toString()?.ifBlank { null } ?: errorDefault
                                }
                            }

                            override fun onRenderProcessGone(
                                view: WebView,
                                detail: RenderProcessGoneDetail,
                            ): Boolean {
                                Log.e(TAG, "WebView render process gone (didCrash=${detail.didCrash()})")
                                viewModel.stopTaskWatches()
                                bridge.detach()
                                webViewRef.value = null
                                runCatching { (view.parent as? ViewGroup)?.removeView(view) }
                                runCatching { view.destroy() }
                                renderError = errorDefault
                                return true
                            }
                        }
                    }
                    if (!WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
                        renderError = errorDefault
                    } else {
                        WebViewCompat.addWebMessageListener(
                            webView,
                            CHAT_WEB_BRIDGE_NAME,
                            setOf(CHAT_WEB_ORIGIN),
                        ) { source, message, sourceOrigin, isMainFrame, replyProxy ->
                            if (source !== webViewRef.value || !isMainFrame || sourceOrigin.toString() != CHAT_WEB_ORIGIN) {
                                return@addWebMessageListener
                            }
                            val action = parseWebPageAction(message.data ?: return@addWebMessageListener)
                                ?: return@addWebMessageListener
                            when (action) {
                                WebPageAction.Ready -> {
                                    renderError = null
                                    viewModel.stopTaskWatches()
                                    val sync = buildList {
                                        add(currentStyle)
                                        add(WebBridgeMessages.insets(readTopPx(), readBottomPx()))
                                        addAll(viewModel.buildWebSyncMessages(viewModel.state.value))
                                    }
                                    bridge.attach(replyProxy, sync)
                                }
                                is WebPageAction.LoadOlder -> viewModel.loadOlder(action.generation, action.beforeSeq)
                                is WebPageAction.ExpandTool -> viewModel.expandTool(action.generation, action.seq)
                                is WebPageAction.TaskControl -> when (action.op) {
                                    "watch" -> viewModel.watchTask(action.generation, action.taskId)
                                    "unwatch" -> viewModel.unwatchTask(action.generation, action.taskId)
                                    "cancel" -> viewModel.cancelTask(action.generation, action.taskId)
                                }
                                is WebPageAction.Edit -> viewModel.startEdit(action.generation, action.seq, action.text)
                                is WebPageAction.Regenerate -> viewModel.requestRegenerate(action.generation, action.seq, noModelText)
                                is WebPageAction.Export -> viewModel.exportReply(action.generation, action.seq)
                                is WebPageAction.Answer -> viewModel.answerOption(action.generation, action.callId, action.option)
                                is WebPageAction.AnswerOther -> viewModel.requestAnswerOther(action.generation, action.callId)
                                is WebPageAction.Retry -> viewModel.retry(action.generation)
                                is WebPageAction.Copy -> viewModel.copyText(action.text)
                                is WebPageAction.OpenLink -> viewModel.openLink(action.url)
                                is WebPageAction.OpenDiff -> viewModel.openDiff(action.generation, action.seq)
                                is WebPageAction.OpenSummary -> viewModel.openSummary(action.generation, action.seq)
                                is WebPageAction.NavigationSwipe -> if (action.generation == viewModel.state.value.view) {
                                    // The page measures in CSS pixels; the host in device pixels.
                                    val scale = source.resources.displayMetrics.density
                                    val distance = action.swipe.distance * scale
                                    dispatchNavigationSwipe(
                                        action.swipe.copy(distance = distance.coerceAtMost(source.width.toFloat()), velocity = action.swipe.velocity * scale),
                                    )
                                }
                            }
                        }
                    }
                    showPage(webView, visible)
                    webView.loadUrl(CHAT_WEB_ENTRY_URL)
                    webViewRef.value = webView
                    webView
                },
                update = { webView ->
                    if (webViewRef.value !== webView) return@AndroidView
                    webView.settings.textZoom = (density.fontScale * 100).roundToInt()
                    webView.setBackgroundColor(scheme.background.toArgb())
                    if (webView.isVisible != visible) showPage(webView, visible)
                },
            )
        }

        renderError?.let { message ->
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
                        onClick = {
                            renderError = null
                            reloadToken += 1
                        },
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

internal fun openExternalUri(context: android.content.Context, uri: Uri) {
    val scheme = uri.scheme?.lowercase(Locale.US)
    if (scheme != "http" && scheme != "https") return
    runCatching {
        context.startActivity(Intent(Intent.ACTION_VIEW, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }
}
