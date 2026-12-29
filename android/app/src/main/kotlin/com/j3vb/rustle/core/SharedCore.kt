// One mailbox for the whole app: the window and the check in the background use the same one.
// Two on one store could send a waiting mail twice.
package com.j3vb.rustle.core

import android.content.Context
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking

class SharedCore(private val make: (Context) -> MailCore) {
    private var core: MailCore? = null
    private var holders = 0

    @Volatile
    private var closing: Job? = null

    /** Every [hold] needs one [release]. */
    @Synchronized
    fun hold(context: Context): MailCore {
        holders++
        return core ?: make(context.applicationContext).also { core = it }
    }

    /** The last one out closes the mailbox. */
    @Synchronized
    fun release() {
        if (--holders > 0) return
        val old = core ?: return
        core = null
        val before = closing
        closing = CoroutineScope(Dispatchers.IO).launch {
            before?.join()
            old.shutdown()
        }
    }

    /** A new mailbox waits here until the one before it is closed. Not for the drawing thread. */
    fun awaitClosed() = runBlocking { closing?.join() }
}
