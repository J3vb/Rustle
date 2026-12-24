// The one window of the app. It ties the screens to the phone: fonts, web view, back, links.
package com.j3vb.rustle

import android.content.ActivityNotFoundException
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.j3vb.rustle.mailpage.MailWebView
import com.j3vb.rustle.sample.SampleCore
import com.j3vb.rustle.ui.Fonts
import com.j3vb.rustle.ui.NightTheme
import com.j3vb.rustle.ui.Now
import com.j3vb.rustle.ui.RustleScreens
import java.time.ZoneId
import kotlinx.coroutines.runBlocking

/** Keeps the open mail and the list when the phone is turned. */
class MainModel : ViewModel() {
    val app = AppModel(SampleCore(seconds()), viewModelScope)
}

class MainActivity : ComponentActivity() {
    private val main: MainModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val dark = SystemBarStyle.dark(Color.TRANSPARENT)
        enableEdgeToEdge(dark, dark)
        setContent {
            NightTheme(FONTS) {
                val reading by main.app.reading.collectAsState()
                RustleScreens(main.app, { Now(seconds(), ZoneId.systemDefault()) }) { mail, modifier ->
                    MailWebView(
                        mail,
                        // The web view asks on a thread of its own and waits for the answer.
                        picture = { request -> runBlocking { main.app.picture(mail.row.id, request) } },
                        onLink = ::openLink,
                        modifier,
                    )
                }
                BackHandler(reading != null) { main.app.close() }
            }
        }
    }

    private fun openLink(url: String) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE))
        } catch (_: ActivityNotFoundException) {
            main.app.say("No app on this phone opens that link.")
        }
    }
}

private fun seconds() = System.currentTimeMillis() / 1000

internal val FONTS = Fonts(
    text = FontFamily(
        Font(R.font.ibm_plex_sans_regular),
        Font(R.font.ibm_plex_sans_semibold, FontWeight.SemiBold),
    ),
    mono = FontFamily(Font(R.font.jetbrains_mono_regular)),
)
