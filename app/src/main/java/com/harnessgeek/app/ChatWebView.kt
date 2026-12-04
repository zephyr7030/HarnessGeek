package com.harnessgeek.app

import android.annotation.SuppressLint
import android.content.ClipData
import android.content.ClipboardManager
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
import androidx.compose.foundation.isSystemInDarkTheme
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
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.webkit.JavaScriptReplyProxy
import androidx.webkit.WebViewAssetLoader
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.io.ByteArrayInputStream
import java.util.Locale
import kotlinx.coroutines.launch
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
    fontScale: Float,
    localeTag: String,
): JsonObject = WebBridgeMessages.style(
    dark = dark,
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
    fontScale = fontScale,
    locale = localeTag,
)

private fun emptyResponse(code: Int, reason: String): WebResourceResponse =
    WebResourceResponse("text/plain", "utf-8", code, reason, emptyMap(), ByteArrayInputStream(ByteArray(0)))

@SuppressLint("SetJavaScriptEnabled")
@Composable
internal fun ChatWebView(
    viewModel: ChatViewModel,
    state: ChatState,
    bottomInsetCssPx: Float,
    visible: Boolean,
    onOpenDiff: (List<Long>) -> Unit,
    onAnswerOther: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val scheme = MaterialTheme.colorScheme
    val dark = isSystemInDarkTheme()
    val fontScale = LocalDensity.current.fontScale
    val localeTag = LocalConfiguration.current.locales[0]?.toLanguageTag() ?: "en"

    val currentStyle by rememberUpdatedState(themeStyleMessage(dark, scheme, fontScale, localeTag))
    val currentBottomPx by rememberUpdatedState(bottomInsetCssPx)
    val currentSessionId by rememberUpdatedState(state.sessionId)
    val latestState by rememberUpdatedState(state)
    val openDiffCallback by rememberUpdatedState(onOpenDiff)
    val answerOtherCallback by rememberUpdatedState(onAnswerOther)

    var reloadToken by remember { mutableIntStateOf(0) }
    var renderError by remember { mutableStateOf<String?>(null) }
    val bridge = remember(reloadToken) { WebChatBridgeSession() }
    val errorDefault = stringResource(R.string.chat_web_error)

    LaunchedEffect(bridge, currentStyle) {
        if (bridge.isReady) bridge.send(currentStyle)
    }

    LaunchedEffect(bridge, currentBottomPx) {
        if (bridge.isReady) bridge.send(WebBridgeMessages.insets(currentBottomPx))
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
                    bridge.detach()
                    webViewRef.value?.let { wv ->
                        wv.stopLoading()
                        wv.destroy()
                    }
                    webViewRef.value = null
                }
            }

            AndroidView(
                modifier = Modifier.fillMaxSize(),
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
                                        if (route.sessionId != currentSessionId) {
                                            emptyResponse(404, "Not Found")
                                        } else {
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
                                    }
                                    ChatWebRoute.Blocked -> emptyResponse(403, "Blocked")
                                }
                            }

                            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                                val url = request.url
                                if (routeChatUrl(url.scheme, url.host, url.encodedPath) is ChatWebRoute.Asset) {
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
                                bridge.detach()
                                webViewRef.value = null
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
                        ) { _, message, sourceOrigin, isMainFrame, replyProxy ->
                            if (!isMainFrame || sourceOrigin.toString() != CHAT_WEB_ORIGIN) return@addWebMessageListener
                            val action = parseWebPageAction(message.data ?: return@addWebMessageListener)
                                ?: return@addWebMessageListener
                            when (action) {
                                WebPageAction.Ready -> {
                                    renderError = null
                                    val sync = buildList {
                                        add(currentStyle)
                                        add(WebBridgeMessages.insets(currentBottomPx))
                                        addAll(viewModel.buildWebSyncMessages(latestState))
                                    }
                                    bridge.attach(replyProxy, sync)
                                }
                                is WebPageAction.LoadOlder -> {
                                    val current = latestState
                                    if (action.generation == current.view &&
                                        action.beforeSeq == current.timeline.firstSeq
                                    ) {
                                        viewModel.loadOlder()
                                    }
                                }
                                is WebPageAction.ExpandTool -> {
                                    val gen = action.generation
                                    if (gen == latestState.view) {
                                        scope.launch {
                                            val recordJson = viewModel.rawRecord(action.seq) ?: return@launch
                                            bridge.send(WebBridgeMessages.toolResult(gen, action.seq, recordJson))
                                        }
                                    }
                                }
                                is WebPageAction.TaskControl -> {
                                    val gen = action.generation
                                    if (gen == latestState.view) {
                                        scope.launch {
                                            runCatching {
                                                viewModel.commandTask(action.taskId, cancel = action.op == "cancel")
                                            }.onSuccess { result ->
                                                bridge.send(WebBridgeMessages.taskOutput(gen, action.taskId, result))
                                            }
                                        }
                                    }
                                }
                                is WebPageAction.Edit -> {
                                    if (action.generation == latestState.view) {
                                        viewModel.edit(action.seq, action.text)
                                    }
                                }
                                is WebPageAction.Regenerate -> {
                                    if (action.generation == latestState.view) {
                                        viewModel.regenerate(action.seq, model = null)
                                    }
                                }
                                is WebPageAction.Export -> Unit
                                is WebPageAction.Answer -> {
                                    if (action.generation == latestState.view) {
                                        viewModel.answer(action.option, action.callId)
                                    }
                                }
                                is WebPageAction.AnswerOther -> {
                                    if (action.generation == latestState.view) {
                                        answerOtherCallback(action.callId)
                                    }
                                }
                                is WebPageAction.Retry -> {
                                    if (action.generation == latestState.view) {
                                        viewModel.retry()
                                    }
                                }
                                is WebPageAction.Copy -> {
                                    val clipboard = ctx.getSystemService(ClipboardManager::class.java)
                                    clipboard?.setPrimaryClip(ClipData.newPlainText(null, action.text))
                                }
                                is WebPageAction.OpenLink -> {
                                    runCatching { Uri.parse(action.url) }.getOrNull()?.let { openExternalUri(ctx, it) }
                                }
                                is WebPageAction.OpenDiff -> {
                                    if (action.generation == latestState.view) {
                                        openDiffCallback(listOf(action.seq))
                                    }
                                }
                                is WebPageAction.OpenSummary -> Unit
                            }
                        }
                    }
                    webView.visibility = if (visible) View.VISIBLE else View.INVISIBLE
                    webView.loadUrl(CHAT_WEB_ENTRY_URL)
                    webViewRef.value = webView
                    webView
                },
                update = { webView ->
                    webView.setBackgroundColor(scheme.background.toArgb())
                    val targetVis = if (visible) View.VISIBLE else View.INVISIBLE
                    if (webView.visibility != targetVis) {
                        webView.visibility = targetVis
                    }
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

private fun openExternalUri(context: android.content.Context, uri: Uri) {
    val scheme = uri.scheme?.lowercase(Locale.US)
    if (scheme != "http" && scheme != "https") return
    runCatching {
        context.startActivity(Intent(Intent.ACTION_VIEW, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }
}
