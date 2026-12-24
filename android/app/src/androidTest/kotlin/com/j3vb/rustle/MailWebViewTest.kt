package com.j3vb.rustle

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.os.SystemClock
import android.view.MotionEvent
import android.webkit.WebView
import androidx.activity.ComponentActivity
import androidx.test.ext.junit.rules.ActivityScenarioRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.j3vb.rustle.core.OpenMail
import com.j3vb.rustle.core.Picture
import com.j3vb.rustle.mailpage.MailClient
import com.j3vb.rustle.mailpage.PAGE_URL
import com.j3vb.rustle.mailpage.mailWebView
import com.j3vb.rustle.sample.SampleCore
import java.io.ByteArrayOutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.SocketTimeoutException
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** The real web view of the phone, with a page as bad as a mail could make it. */
@RunWith(AndroidJUnit4::class)
class MailWebViewTest {
    @get:Rule val activity = ActivityScenarioRule(ComponentActivity::class.java)

    private val links = CopyOnWriteArrayList<String>()
    private val asked = CopyOnWriteArrayList<String>()
    private lateinit var view: WebView

    private fun show(body: String, head: String = "") {
        val sample: OpenMail = runBlocking { SampleCore(1_797_000_000).open(1) }
        val html = "<!DOCTYPE html><html><head><title>the mail</title>$head</head><body>$body</body></html>"
        activity.scenario.onActivity { window ->
            view = mailWebView(window, { links += it }, { error("the web view crashed") })
            window.setContentView(view)
            (view.webViewClient as MailClient).show(sample.copy(html = html)) { request ->
                asked += request
                Picture("image/png", orangeSquare())
            }
            view.loadUrl(PAGE_URL)
        }
        waitFor("the page is there") { onScreen { view.title == "the mail" && view.progress == 100 } }
    }

    private fun orangeSquare(): ByteArray {
        val square = Bitmap.createBitmap(8, 8, Bitmap.Config.ARGB_8888).apply { eraseColor(ORANGE) }
        return ByteArrayOutputStream().also { square.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }

    private fun <T> onScreen(look: () -> T): T {
        var seen: Result<T>? = null
        InstrumentationRegistry.getInstrumentation().runOnMainSync { seen = runCatching(look) }
        return seen!!.getOrThrow()
    }

    private fun waitFor(what: String, check: () -> Boolean) {
        val end = SystemClock.uptimeMillis() + 20_000
        while (!check()) {
            assertTrue("waited too long: $what", SystemClock.uptimeMillis() < end)
            SystemClock.sleep(100)
        }
    }

    private fun middle(): Int = onScreen {
        val drawn = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
        view.draw(Canvas(drawn))
        drawn.getPixel(view.width / 2, view.height / 2)
    }

    private fun tapTheMiddle() {
        val at = IntArray(2)
        onScreen { view.getLocationOnScreen(at) }
        val x = at[0] + view.width / 2f
        val y = at[1] + view.height / 2f
        val down = SystemClock.uptimeMillis()
        for (action in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
            InstrumentationRegistry.getInstrumentation()
                .sendPointerSync(MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 0))
        }
    }

    @Test
    fun aPictureIsAskedFromTheAppAndDrawn() {
        show("<img src=\"/pic?src=cid%3Alogo\" style=\"position:fixed;top:0;left:0;width:100%;height:100%\">")
        assertEquals(listOf("/pic?src=cid%3Alogo"), asked)
        waitFor("the picture is drawn") { middle() == ORANGE }
    }

    @Test
    fun nothingInAMailReachesTheNetworkOrRuns() {
        ServerSocket(0, 5, InetAddress.getByName("127.0.0.1")).use { server ->
            val out = "http://127.0.0.1:${server.localPort}"
            show(
                head = "<meta http-equiv=\"refresh\" content=\"0;url=$out/refresh\">" +
                    "<link rel=\"stylesheet\" href=\"$out/style.css\"><link rel=\"preconnect\" href=\"$out\">" +
                    "<style>@import url($out/import.css);body{background:url($out/background.png)}</style>",
                body = "<img src=\"$out/tracker.png\"><iframe src=\"$out/frame\"></iframe>" +
                    "<video src=\"$out/film\" autoplay></video><object data=\"$out/object\"></object>" +
                    "<script>document.title='it ran';location='$out/script'</script>" +
                    "<img src=\"x\" onerror=\"document.title='it ran'\">",
            )
            assertNull(server.visitor())
            assertEquals("the mail", onScreen { view.title })
            assertEquals(PAGE_URL, onScreen { view.url })
            assertTrue("a page cannot open a link by itself: $links", links.isEmpty())
        }
    }

    /** Opening a connection ahead of time already tells the sender that the mail is open, and from where. */
    @Test
    fun aMailCannotEvenOpenAConnection() {
        ServerSocket(0, 5, InetAddress.getByName("127.0.0.1")).use { server ->
            val out = "http://127.0.0.1:${server.localPort}"
            show("Hello", head = "<link rel=\"preconnect\" href=\"$out\">")
            assertNull(server.visitor())
        }
    }

    /** What came in within a few seconds: the first line of a request, or that it was only a connection. */
    private fun ServerSocket.visitor(): String? {
        soTimeout = 3_000
        val visitor = try {
            accept()
        } catch (_: SocketTimeoutException) {
            return null
        }
        return visitor.use {
            it.soTimeout = 1_000
            val line = try {
                it.getInputStream().bufferedReader().readLine()
            } catch (_: SocketTimeoutException) {
                null
            }
            line ?: "a connection without a request"
        }
    }

    @Test
    fun aTappedLinkGoesToTheAppAndTheMailStays() {
        show(
            "<a href=\"https://kade.example/track\" " +
                "style=\"position:fixed;top:0;left:0;width:100%;height:100%;background:#1F5F8B\">Track</a>",
        )
        waitFor("the link is drawn") { middle() == Color.rgb(0x1F, 0x5F, 0x8B) }
        tapTheMiddle()
        waitFor("the link is handed over") { links.isNotEmpty() }
        assertEquals(listOf("https://kade.example/track"), links)
        assertEquals(PAGE_URL, onScreen { view.url })
    }

    private companion object {
        val ORANGE = Color.rgb(0xE8, 0x91, 0x4F)
    }
}
