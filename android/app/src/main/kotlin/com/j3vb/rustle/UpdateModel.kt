// A newer Rustle: look for it, download it when asked, and hand it to Android when asked.
// No Android in here, so it is tested on the PC.
package com.j3vb.rustle

import com.j3vb.rustle.core.CoreException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

private const val DAY = 24 * 60 * 60 * 1000L

/** Where newer versions come from. Both throw [CoreException]. */
interface Updater {
    /** The newer version there is, or null. */
    suspend fun find(): String?

    /** Download [version] and check that it may be installed over this app. */
    suspend fun download(version: String)
}

object NoUpdates : Updater {
    override suspend fun find(): String? = null

    override suspend fun download(version: String) = Unit
}

sealed interface Update {
    /** Not looked yet, or a look of its own that did not work out. */
    data object Unknown : Update

    data object Checking : Update

    data object UpToDate : Update

    data class CheckFailed(val why: String) : Update

    /** [problem] says why the last download did not work. */
    data class Found(val version: String, val problem: String? = null) : Update

    data class Fetching(val version: String) : Update

    data class Ready(val version: String) : Update

    /** There is something to show on the card. */
    val offered get() = this is Found || this is Fetching || this is Ready
}

class UpdateModel(
    private val updater: Updater,
    private val scope: CoroutineScope,
    private val settings: SettingsModel,
    private val clock: () -> Long,
) {
    private val now = MutableStateFlow<Update>(Update.Unknown)
    private val away = MutableStateFlow<Update?>(null)
    private var looked: Long? = null

    val state: StateFlow<Update> = now.asStateFlow()

    /** What "Later" was said to. Its card stays away; a next step brings the card back. */
    val hidden: StateFlow<Update?> = away.asStateFlow()

    /** Once a day, unless the person only wants to look by hand. */
    fun lookByItself() {
        if (!settings.settings.value.updatesByThemselves) return
        val last = looked
        if (last == null || clock() - last >= DAY) look(asked = false)
    }

    /** The button under Help. */
    fun check() = look(asked = true)

    private fun look(asked: Boolean) {
        val before = now.value
        // Nothing to look for while one is coming in or waiting.
        if (before is Update.Checking || before is Update.Fetching || before is Update.Ready) return
        looked = clock()
        if (asked) away.value = null
        now.value = Update.Checking
        scope.launch {
            now.value = try {
                updater.find()?.let { Update.Found(it) } ?: Update.UpToDate
            } catch (e: CoreException) {
                when {
                    asked -> Update.CheckFailed(e.message)
                    // A version that was found before is still there.
                    before is Update.Found -> before
                    else -> Update.Unknown
                }
            }
        }
    }

    fun download() {
        val found = now.value as? Update.Found ?: return
        away.value = null
        now.value = Update.Fetching(found.version)
        scope.launch {
            now.value = try {
                updater.download(found.version)
                Update.Ready(found.version)
            } catch (e: CoreException) {
                // A newer one may have come out meanwhile.
                val newest = try {
                    updater.find()
                } catch (_: CoreException) {
                    found.version
                }
                newest?.let { Update.Found(it, e.message) } ?: Update.UpToDate
            }
        }
    }

    fun later() {
        away.value = now.value
    }
}
