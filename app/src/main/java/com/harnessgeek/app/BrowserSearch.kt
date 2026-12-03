package com.harnessgeek.app

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import android.view.View.MeasureSpec
import android.webkit.CookieManager
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.core.net.toUri
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull

/** The WebView belongs to one request and stays outside the activity's view hierarchy. */
internal class BrowserSearch(private val context: Context) {
    private val browser = Mutex()
    private val extraction by lazy {
        context.assets.open("bing_results.js").bufferedReader().use { it.readText() }
    }

    suspend fun handle(payload: JsonObject): JsonElement {
        val query = (payload["query"] as? JsonPrimitive)?.contentOrNull?.trim()
            ?.takeIf { it.isNotBlank() && '\u0000' !in it }
            ?: return frontendError("INVALID_ARGUMENT", "search query is missing")
        return withTimeoutOrNull(SEARCH_MILLIS) {
            browser.withLock { search(query) }
        } ?: frontendError("TIMEOUT", "Bing did not return readable search results in time")
    }

    @SuppressLint("SetJavaScriptEnabled")
    private suspend fun search(query: String): JsonElement {
        val view = WebView(context)
        val loaded = CompletableDeferred<Unit>()
        val failed = CompletableDeferred<JsonObject>()
        var rendererGone = false
        try {
            // Only the fixed search origin can be loaded as the main page. The page never gets a
            // Java interface or access to app files, even while its scripts render the results.
            view.settings.apply {
                javaScriptEnabled = true
                domStorageEnabled = true
                allowFileAccess = false
                allowContentAccess = false
                mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
                cacheMode = WebSettings.LOAD_NO_CACHE
                setGeolocationEnabled(false)
            }
            CookieManager.getInstance().setAcceptThirdPartyCookies(view, false)
            view.webViewClient = object : WebViewClient() {
                override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                    val refused = request.isForMainFrame && !isBing(request.url)
                    if (refused) failed.complete(frontendError("CAPABILITY_UNAVAILABLE", "Bing redirected outside the search origin"))
                    return refused
                }

                override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
                    if (url == "about:blank") return
                    if (!isBing(url.toUri())) {
                        view.stopLoading()
                        failed.complete(frontendError("CAPABILITY_UNAVAILABLE", "Bing redirected outside the search origin"))
                    }
                }

                override fun onPageFinished(view: WebView, url: String) {
                    if (isBing(url.toUri())) loaded.complete(Unit)
                }

                override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
                    if (request.isForMainFrame) {
                        failed.complete(frontendError("IO_ERROR", "Bing page failed to load (${error.errorCode})"))
                    }
                }

                override fun onReceivedHttpError(view: WebView, request: WebResourceRequest, response: WebResourceResponse) {
                    if (request.isForMainFrame) {
                        failed.complete(frontendError("IO_ERROR", "Bing returned HTTP ${response.statusCode}"))
                    }
                }

                override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
                    rendererGone = true
                    failed.complete(frontendError("CAPABILITY_UNAVAILABLE", "the Android WebView renderer ended"))
                    return true
                }
            }
            val display = context.resources.displayMetrics
            view.measure(
                MeasureSpec.makeMeasureSpec(display.widthPixels, MeasureSpec.EXACTLY),
                MeasureSpec.makeMeasureSpec(display.heightPixels, MeasureSpec.EXACTLY),
            )
            view.layout(0, 0, view.measuredWidth, view.measuredHeight)
            view.loadUrl(Uri.Builder().scheme("https").authority("www.bing.com").appendPath("search").appendQueryParameter("q", query).build().toString())
            val loadFailure = select<JsonObject?> {
                failed.onAwait { it }
                loaded.onAwait { null }
            }
            if (loadFailure != null) return loadFailure
            while (true) {
                if (failed.isCompleted) return failed.await()
                val result = CompletableDeferred<String>()
                view.evaluateJavascript(extraction) { result.complete(it ?: "null") }
                val response = select<JsonElement> {
                    failed.onAwait { it }
                    result.onAwait { Json.parseToJsonElement(it) }
                }
                when (response) {
                    is JsonArray, is JsonObject -> return response
                    JsonPrimitive("interstitial") -> return frontendError("CAPABILITY_UNAVAILABLE", "Bing requires interaction before showing search results")
                    else -> delay(POLL_MILLIS)
                }
            }
        } finally {
            if (!rendererGone) view.stopLoading()
            view.destroy()
        }
    }

    companion object {
        const val OPERATION = "web_search"
        private const val SEARCH_MILLIS = 13_000L
        private const val POLL_MILLIS = 250L
    }
}

private val BING_HOSTS = setOf("www.bing.com", "cn.bing.com", "bing.com")

private fun isBing(uri: Uri): Boolean = uri.scheme == "https" && (uri.port == -1 || uri.port == 443) &&
    uri.userInfo == null && uri.host in BING_HOSTS
