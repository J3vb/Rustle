// The web view that shows a mail in its original look. Scripts, files and the network are off;
// what the page asks for comes from MailPage, and a tapped link goes to the app.
package com.j3vb.rustle.mailpage

import android.content.Context
import android.graphics.Color
import android.view.ViewGroup
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.viewinterop.AndroidView
import androidx.webkit.ProxyConfig
import androidx.webkit.ProxyController
import androidx.webkit.WebViewFeature
import com.j3vb.rustle.core.OpenMail
import com.j3vb.rustle.core.Picture
import com.j3vb.rustle.ui.LocalSideways
import com.j3vb.rustle.ui.PageNotShown

@Composable
fun MailWebView(
    mail: OpenMail,
    picture: (request: String) -> Picture?,
    onLink: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    // Each mail gets a web view of its own, so nothing of one mail can end up in the next.
    key(mail.row.id) {
        var crashed by remember { mutableStateOf(false) }
        val linkTapped by rememberUpdatedState(onLink)
        val textZoom = (LocalDensity.current.fontScale * 100).toInt()
        val sideways = LocalSideways.current
        if (crashed) {
            PageNotShown(modifier)
        } else {
            AndroidView(
                modifier = modifier,
                factory = { context ->
                    mailWebView(context, { linkTapped(it) }, { crashed = true }).also { sideways.view = it }
                },
                update = { view ->
                    view.settings.textZoom = textZoom
                    if ((view.webViewClient as MailClient).mail != mail) view.show(mail, picture)
                },
                onRelease = { view ->
                    if (sideways.view === view) sideways.view = null
                    (view.webViewClient as MailClient).released = true
                    view.stopLoading()
                    view.destroy()
                },
            )
        }
    }
}

internal fun mailWebView(context: Context, onLink: (String) -> Unit, onCrash: () -> Unit): WebView =
    WebView(context).apply {
        layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        setBackgroundColor(Color.WHITE)
        settings.apply {
            javaScriptEnabled = false
            domStorageEnabled = false
            allowFileAccess = false
            allowContentAccess = false
            blockNetworkLoads = true
            setGeolocationEnabled(false)
            cacheMode = WebSettings.LOAD_NO_CACHE
            // Safe Browsing would send parts of addresses to Google.
            safeBrowsingEnabled = false
            // Fit a wide mail to the screen; pinch to zoom in.
            useWideViewPort = true
            loadWithOverviewMode = true
            builtInZoomControls = true
            displayZoomControls = false
        }
        webViewClient = MailClient(onLink, onCrash)
    }

internal fun WebView.show(mail: OpenMail, picture: (String) -> Picture?) {
    val client = webViewClient as MailClient
    client.show(mail, picture)
    NoWayOut.close(context) { if (!client.released) loadUrl(PAGE_URL) }
}

/**
 * Sends everything the web views of this app want from the network to a proxy that is not there. The other locks stop
 * requests. A page can also ask to connect ahead of time, and that is no request: only this stops it.
 */
private object NoWayOut {
    private var closed = false

    /** [then] runs on the screen's thread, once it is closed. */
    fun close(context: Context, then: () -> Unit) {
        if (closed || !WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)) return then()
        // Without the implicit rules, addresses on the phone itself go there too. No app may listen on port 9.
        val nowhere = ProxyConfig.Builder().addProxyRule("127.0.0.1:9").removeImplicitRules().build()
        ProxyController.getInstance().setProxyOverride(nowhere, context.mainExecutor) {
            closed = true
            then()
        }
    }
}

internal class MailClient(private val onLink: (String) -> Unit, private val onCrash: () -> Unit) : WebViewClient() {
    var mail: OpenMail? = null
        private set

    /** The web view is gone, so nothing may be loaded in it any more. */
    var released = false

    // Written on the screen's thread, read on the web view's own.
    @Volatile private var page: MailPage? = null

    fun show(mail: OpenMail, picture: (String) -> Picture?) {
        this.mail = mail
        page = MailPage(mail, picture)
    }

    override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse {
        val answer = page?.answer(request.url.toString()) ?: Answer(403, "text/plain", PAGE_POLICY, ByteArray(0))
        return WebResourceResponse(
            answer.mime,
            if (answer.mime.startsWith("text/")) "utf-8" else null,
            answer.status,
            if (answer.status == 200) "OK" else "Forbidden",
            mapOf(
                "Content-Security-Policy" to answer.policy,
                "X-Content-Type-Options" to "nosniff",
                "Cache-Control" to "no-store",
            ),
            answer.bytes.inputStream(),
        )
    }

    /** The web view stays on the mail. Only a tap opens a link, not the page by itself. */
    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
        if (request.hasGesture()) linkToOpen(request.url.toString())?.let(onLink)
        return true
    }

    /** Without this, a mail that crashes the web view would take Rustle down with it. */
    override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
        onCrash()
        return true
    }
}
