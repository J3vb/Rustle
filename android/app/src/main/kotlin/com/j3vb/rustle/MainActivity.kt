// The one window of the app. It ties the screens to the phone: fonts, web view, back, links.
package com.j3vb.rustle

import android.Manifest
import android.app.Application
import android.content.ActivityNotFoundException
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.res.Configuration
import android.content.pm.PackageManager
import android.graphics.Color
import android.net.Uri
import android.os.Build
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
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.viewModelScope
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailFile
import com.j3vb.rustle.core.PhoneUpdater
import com.j3vb.rustle.core.SharedCore
import com.j3vb.rustle.core.phoneCore
import com.j3vb.rustle.core.updateFile
import com.j3vb.rustle.core.writeLogs
import com.j3vb.rustle.mailpage.MailWebView
import com.j3vb.rustle.ui.AboutApp
import com.j3vb.rustle.ui.FileActions
import com.j3vb.rustle.ui.Fonts
import com.j3vb.rustle.ui.LockScreen
import com.j3vb.rustle.ui.Night
import com.j3vb.rustle.ui.NightTheme
import com.j3vb.rustle.ui.Now
import com.j3vb.rustle.ui.RustleScreens
import java.io.File
import java.io.IOException
import java.time.ZoneId
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext

/** Where the mail comes from. The tests of the window put made-up mail here. */
internal var cores = SharedCore(::openPhoneCore)

private fun openPhoneCore(context: Context): MailCore =
    phoneCore(context, before = { cores.awaitClosed() }, tell = { Notices(context).show(it) })

/** The check for new mail while Rustle is closed. The tests of the window have none. */
internal var background: (Context, Boolean) -> Unit = ::scheduleMailCheck

/** Where newer versions come from. The tests of the window have none. */
internal var makeUpdater: (Context) -> Updater = ::PhoneUpdater

/** Keeps the open mail and the list when the phone is turned. */
internal var makeLogs: (Context, File) -> Unit = ::writeLogs

class MainModel(app: Application) : AndroidViewModel(app) {
    private val file = PhoneSettings.of(app)

    private val picked = PickedFiles(app.contentResolver, File(app.cacheDir, "picked"))

    private val holder = cores
    private val core = holder.hold(app)

    private val files = MailFiles(core, File(app.cacheDir, "opened"))
    private val fetched = Channel<Intent>(Channel.CONFLATED)
    private var fetching: Job? = null

    /** The file that waits until the person has chosen a folder for it. */
    private var toSave: Pair<Long, MailFile>? = null

    /** Files that are ready for another app. */
    val handOvers: Flow<Intent> = fetched.receiveAsFlow()

    val app = AppModel(core, viewModelScope, file, makeUpdater(app))
    val lock = LockModel(this.app.settings.settings, SystemClock::elapsedRealtime)

    init {
        // Copies that stayed behind when the phone ended the app.
        picked.clear()
        files.clear()
        // A download that was not installed, or that is installed by now.
        updateFile(app).delete()
        val screens = this.app
        viewModelScope.launch { core.problems.collect(screens::say) }
        viewModelScope.launch {
            combine(screens.settings.settings, screens.accounts.filterNotNull()) { settings, accounts ->
                settings.notifications && accounts.isNotEmpty()
            }.distinctUntilChanged().collect { background(app, it) }
        }
    }

    /** Back on the screen: look for new mail at once. */
    fun refresh() {
        viewModelScope.launch { core.refresh() }
    }

    override fun onCleared() {
        holder.release()
    }

    fun open(mail: Long, file: MailFile) = fetch(mail, file) { viewIntent(getApplication<Application>(), it) }

    fun share(mail: Long, file: MailFile) = fetch(mail, file) { shareIntent(getApplication<Application>(), it) }

    /** Only the last one asked for is handed over. */
    private fun fetch(mail: Long, file: MailFile, intent: (File) -> Intent) {
        fetching?.cancel()
        fetching = viewModelScope.launch {
            val slow = sayWhenSlow()
            try {
                fetched.send(intent(files.fetch(mail, file)))
            } catch (e: CoreException) {
                app.say(e.message)
            } finally {
                slow.cancel()
            }
        }
    }

    fun willSave(mail: Long, file: MailFile) {
        toSave = mail to file
    }

    /** [place] is null when the person chose no folder. */
    fun save(place: Uri?) {
        val waiting = toSave
        toSave = null
        if (place == null) return
        val phone = getApplication<Application>().contentResolver
        viewModelScope.launch {
            val slow = sayWhenSlow()
            try {
                // The phone ended the app while the person was choosing.
                val (mail, file) = waiting ?: throw IOException("The file was not saved. Try again.")
                val copy = files.fetch(mail, file)
                withContext(Dispatchers.IO) {
                    saveTo(phone, copy, place)
                    copy.parentFile?.deleteRecursively()
                }
                app.say("The file is saved.")
            } catch (e: CoreException) {
                notSaved(phone, place, e.message)
            } catch (e: IOException) {
                notSaved(phone, place, e.message.orEmpty())
            } finally {
                slow.cancel()
            }
        }
    }

    private suspend fun notSaved(phone: ContentResolver, place: Uri, why: String) {
        withContext(Dispatchers.IO) { takeAway(phone, place) }
        app.say(why)
    }

    private fun sayWhenSlow() = viewModelScope.launch {
        delay(500)
        app.say("Getting the file…")
    }

    fun shareLogs() {
        viewModelScope.launch {
            try {
                fetched.send(shareIntent(getApplication<Application>(), logs()))
            } catch (e: IOException) {
                app.say(e.message.orEmpty())
            }
        }
    }

    /** [place] is null when the person chose no folder. */
    fun saveLogs(place: Uri?) {
        if (place == null) return
        val phone = getApplication<Application>().contentResolver
        viewModelScope.launch {
            try {
                val logs = logs()
                withContext(Dispatchers.IO) { saveTo(phone, logs, place) }
                app.say("The log file is saved.")
            } catch (e: IOException) {
                notSaved(phone, place, e.message.orEmpty())
            }
        }
    }

    private suspend fun logs(): File = withContext(Dispatchers.IO) {
        val phone = getApplication<Application>()
        freshLogs(File(phone.cacheDir, "logs-out")) { makeLogs(phone, it) }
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

internal class PhoneSettings(private val preferences: SharedPreferences) : SettingsFile {
    override fun read(name: String): String? = preferences.getString(name, null)

    override fun write(name: String, value: String) = preferences.edit().putString(name, value).apply()

    companion object {
        fun of(context: Context) = PhoneSettings(context.getSharedPreferences("settings", Context.MODE_PRIVATE))
    }
}

class MainActivity : ComponentActivity() {
    private val main: MainModel by viewModels()
    private val phoneLock by lazy { PhoneLock(this) }
    private val picker = registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { main.attach(it) }
    private val saver = registerForActivityResult(
        // No kind here, or the phone could change the end of the name.
        ActivityResultContracts.CreateDocument("application/octet-stream"),
    ) { main.save(it) }
    private val logSaver = registerForActivityResult(ActivityResultContracts.CreateDocument("application/zip")) {
        main.saveLogs(it)
    }
    private val asker = registerForActivityResult(ActivityResultContracts.RequestPermission()) { allowed ->
        if (!allowed) main.app.say("To see new mail, allow notifications for Rustle in the settings of the phone.")
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val phoneIsDark = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK ==
            Configuration.UI_MODE_NIGHT_YES
        dress(main.app.settings.settings.value.theme.isLight(phoneIsDark))
        val version = packageManager.getPackageInfo(packageName, 0).versionName.orEmpty()
        val about = AboutApp(version, ::confirm, ::openLink, ::install, main::shareLogs, ::saveLogs)
        phoneLock.hideInOpenApps(main.app.settings.settings.value.lock)
        lifecycleScope.launch {
            main.app.settings.settings.map { it.lock }.distinctUntilChanged().collect(phoneLock::hideInOpenApps)
        }
        lifecycleScope.launch {
            // Asked once there is mail to tell about, and again when the switch is turned on.
            combine(main.app.settings.settings, main.app.accounts) { settings, accounts ->
                settings.notifications && !accounts.isNullOrEmpty()
            }.distinctUntilChanged().collect { if (it) askToNotify() }
        }
        lifecycleScope.launch {
            main.app.adding.flatMapLatest { it?.computer ?: flowOf(null) }
                .flatMapLatest { it?.needsScreen ?: flowOf(false) }
                .collect(::stayAwake)
        }
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.RESUMED) { main.handOvers.collect(::handOver) }
        }
        setContent {
            val settings by main.app.settings.settings.collectAsState()
            val light = settings.theme.isLight(isSystemInDarkTheme())
            LaunchedEffect(light) { dress(light) }
            NightTheme(FONTS) {
                val locked by main.lock.locked.collectAsState()
                val problem by main.lock.problem.collectAsState()
                if (locked) LockScreen(problem, ::unlock) else Screens(about)
            }
        }
    }

    /** The colours of the screens, and of what the phone draws around them. */
    private fun dress(light: Boolean) {
        Night.light = light
        val bar = if (light) {
            SystemBarStyle.light(Color.TRANSPARENT, Color.TRANSPARENT)
        } else {
            SystemBarStyle.dark(Color.TRANSPARENT)
        }
        enableEdgeToEdge(bar, bar)
        window.decorView.setBackgroundColor(Night.ground.toArgb())
    }

    @Composable
    private fun Screens(about: AboutApp) {
        RustleScreens(
            main.app,
            clock = { Now(seconds(), ZoneId.systemDefault()) },
            about,
            onAttach = ::pick,
            camera = { onRead, modifier -> CodeCamera(onRead, modifier) },
            files = FileActions(main::open, ::save, main::share),
            back = { enabled, onBack -> BackHandler(enabled, onBack) },
        ) { mail, modifier ->
            MailWebView(
                mail,
                // The web view asks on a thread of its own and waits for the answer.
                picture = { request -> runBlocking { main.app.picture(mail.row.id, request) } },
                onLink = { main.app.tapLink(it, ::openLink) },
                modifier,
            )
        }
    }

    override fun onStart() {
        super.onStart()
        onScreen = true
        Notices(this).clear()
        main.lock.returned()
        main.refresh()
        main.app.updates.lookByItself()
    }

    override fun onStop() {
        super.onStop()
        onScreen = false
        main.app.writing.value?.keepNow()
        main.app.editing.value?.keepNow()
        if (!isChangingConfigurations) main.app.triage.commit()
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

    private fun handOver(intent: Intent) {
        // It took so long that Rustle was locked meanwhile. Then no file of a mail may show up.
        if (main.lock.locked.value) return
        try {
            startActivity(intent)
        } catch (_: ActivityNotFoundException) {
            main.app.say("No app on this phone opens this file. You can save it.")
        }
    }

    private fun install() {
        try {
            startActivity(installIntent(this, updateFile(this)))
        } catch (_: ActivityNotFoundException) {
            main.app.say("This phone can not install the download.")
        }
    }

    private fun saveLogs() {
        try {
            logSaver.launch(logFileName())
        } catch (_: ActivityNotFoundException) {
            main.app.say("No app on this phone can choose a folder.")
        }
    }

    private fun save(mail: Long, file: MailFile) {
        main.willSave(mail, file)
        try {
            saver.launch(safeName(file.name))
        } catch (_: ActivityNotFoundException) {
            main.app.say("No app on this phone can choose a folder.")
        }
    }

    private fun stayAwake(on: Boolean) {
        val flag = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
        if (on) window.addFlags(flag) else window.clearFlags(flag)
    }

    private fun askToNotify() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return
        asker.launch(Manifest.permission.POST_NOTIFICATIONS)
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
