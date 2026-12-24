// The one window of the app. It ties the screens to the phone: fonts, web view, back, links.
package com.j3vb.rustle

import android.app.Application
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.os.SystemClock
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.viewModelScope
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.phoneCore
import com.j3vb.rustle.mailpage.MailWebView
import com.j3vb.rustle.ui.AboutApp
import com.j3vb.rustle.ui.Fonts
import com.j3vb.rustle.ui.LockScreen
import com.j3vb.rustle.ui.NightTheme
import com.j3vb.rustle.ui.Now
import com.j3vb.rustle.ui.RustleScreens
import java.io.File
import java.io.IOException
import java.time.ZoneId
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext

/** Where the mail comes from. The tests of the window put made-up mail here. */
internal var makeCore: (Context) -> MailCore = ::phoneCore

/** Keeps the open mail and the list when the phone is turned. */
class MainModel(app: Application) : AndroidViewModel(app) {
    private val file = PhoneSettings(app.getSharedPreferences("settings", Context.MODE_PRIVATE))

    private val picked = PickedFiles(app.contentResolver, File(app.cacheDir, "picked"))

    private val core = makeCore(app)

    val app = AppModel(core, viewModelScope, file)
    val lock = LockModel(this.app.settings.settings, SystemClock::elapsedRealtime)

    init {
        // Copies that stayed behind when the phone ended the app.
        picked.clear()
        val screens = this.app
        viewModelScope.launch { core.problems.collect(screens::say) }
    }

    /** Back on the screen: look for new mail at once. */
    fun refresh() {
        viewModelScope.launch { core.refresh() }
    }

    override fun onCleared() {
        // The model's own scope is gone by now.
        CoroutineScope(Dispatchers.IO).launch { core.shutdown() }
    }

    fun attach(uris: List<Uri>) {
        if (uris.isEmpty()) return
        viewModelScope.launch {
            try {
                val files = withContext(Dispatchers.IO) { picked.copy(uris) }
                val mail = app.writing.value
                if (mail != null) mail.attach(files) else withContext(Dispatchers.IO) { picked.clear() }
            } catch (e: IOException) {
                app.say(e.message ?: PickedFiles.UNREADABLE)
            }
        }
    }
}

private class PhoneSettings(private val preferences: SharedPreferences) : SettingsFile {
    override fun read(name: String): String? = preferences.getString(name, null)

    override fun write(name: String, value: String) = preferences.edit().putString(name, value).apply()
}

class MainActivity : ComponentActivity() {
    private val main: MainModel by viewModels()
    private val phoneLock by lazy { PhoneLock(this) }
    private val picker = registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { main.attach(it) }

    @OptIn(ExperimentalCoroutinesApi::class)
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val dark = SystemBarStyle.dark(Color.TRANSPARENT)
        enableEdgeToEdge(dark, dark)
        val version = packageManager.getPackageInfo(packageName, 0).versionName.orEmpty()
        val about = AboutApp(version, ::confirm, ::openLink)
        phoneLock.hideInOpenApps(main.app.settings.settings.value.lock)
        lifecycleScope.launch {
            main.app.settings.settings.map { it.lock }.distinctUntilChanged().collect(phoneLock::hideInOpenApps)
        }
        lifecycleScope.launch {
            main.app.adding.flatMapLatest { it?.computer ?: flowOf(null) }
                .flatMapLatest { it?.needsScreen ?: flowOf(false) }
                .collect(::stayAwake)
        }
        setContent {
            NightTheme(FONTS) {
                val locked by main.lock.locked.collectAsState()
                val problem by main.lock.problem.collectAsState()
                if (locked) LockScreen(problem, ::unlock) else Screens(about)
            }
        }
    }

    @Composable
    private fun Screens(about: AboutApp) {
        RustleScreens(
            main.app,
            clock = { Now(seconds(), ZoneId.systemDefault()) },
            about,
            onAttach = ::pick,
            camera = { onRead, modifier -> CodeCamera(onRead, modifier) },
            back = { enabled, onBack -> BackHandler(enabled, onBack) },
        ) { mail, modifier ->
            MailWebView(
                mail,
                // The web view asks on a thread of its own and waits for the answer.
                picture = { request -> runBlocking { main.app.picture(mail.row.id, request) } },
                onLink = ::openLink,
                modifier,
            )
        }
    }

    override fun onStart() {
        super.onStart()
        main.lock.returned()
        main.refresh()
    }

    override fun onStop() {
        super.onStop()
        main.app.writing.value?.keepNow()
        // Turning the phone is not leaving.
        if (!isChangingConfigurations) main.lock.left()
    }

    override fun onResume() {
        super.onResume()
        if (main.lock.asksByItself()) unlock()
    }

    private fun unlock() {
        // Taking the screen lock off the phone took its PIN. With nothing left to ask, the mail must not stay shut.
        if (!phoneLock.works) return main.lock.unlock()
        main.lock.asking()
        phoneLock.ask("Open Rustle", main.lock::unlock, main.lock::notUnlocked)
    }

    private fun confirm(then: () -> Unit) {
        if (!phoneLock.works) return main.app.say("First set a screen lock in the settings of the phone.")
        phoneLock.ask("Lock Rustle", then) { problem, _ -> if (problem != null) main.app.say(problem) }
    }

    private fun stayAwake(on: Boolean) {
        val flag = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
        if (on) window.addFlags(flag) else window.clearFlags(flag)
    }

    private fun pick() {
        try {
            picker.launch(arrayOf("*/*"))
        } catch (_: ActivityNotFoundException) {
            main.app.say("No app on this phone can show your files.")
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
