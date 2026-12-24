// When Rustle hides the mail until the person shows who they are. The phone itself does the asking.
package com.j3vb.rustle

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** [clock] counts milliseconds and also runs while the phone sleeps. Nobody can set it back. */
class LockModel(private val settings: StateFlow<Settings>, private val clock: () -> Long) {
    private val shut = MutableStateFlow(settings.value.lock)
    private val wrong = MutableStateFlow<String?>(null)
    private var leftAt: Long? = null
    private var asking = false
    private var asked = false

    val locked: StateFlow<Boolean> = shut.asStateFlow()

    /** Why the phone could not ask, for the lock screen. */
    val problem: StateFlow<String?> = wrong.asStateFlow()

    /** The app is no longer on the screen. */
    fun left() {
        if (!settings.value.lock) return
        if (shut.value) {
            // The phone can ask for its PIN on a screen of its own. That is not leaving.
            if (!asking) asked = false
            return
        }
        leftAt = clock()
        if (settings.value.lockAfter == LockAfter.AtOnce) lock()
    }

    fun returned() {
        val since = leftAt ?: return
        leftAt = null
        if (settings.value.lock && clock() - since >= settings.value.lockAfter.millis) lock()
    }

    private fun lock() {
        leftAt = null
        shut.value = true
        wrong.value = null
        asked = false
    }

    /** The question comes by itself once. After Cancel it waits for the button. */
    fun asksByItself(): Boolean = shut.value && !asked && !asking

    fun asking() {
        asking = true
        asked = true
        wrong.value = null
    }

    fun unlock() {
        asking = false
        leftAt = null
        wrong.value = null
        shut.value = false
    }

    /** [again]: the phone took its question away, not the person, so it may come back by itself. */
    fun notUnlocked(problem: String?, again: Boolean) {
        asking = false
        wrong.value = problem
        if (again) asked = false
    }
}
