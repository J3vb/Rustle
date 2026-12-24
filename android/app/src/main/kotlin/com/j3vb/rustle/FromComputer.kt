// Getting the accounts from Rustle on the computer: scan its code, compare the digits, take the accounts in.
package com.j3vb.rustle

import com.j3vb.rustle.core.ComputerLink
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.Moved
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

/** Where the move is. None of these holds the scanned text, because there is a key in it. */
sealed interface MoveStep {
    /** The camera looks for the code. */
    data object Scan : MoveStep

    /** The code is read, the computer has not answered yet. */
    data object Connect : MoveStep

    /** Both show [code]. The computer waits for Confirm. */
    data class Compare(val code: String) : MoveStep

    data class Done(val moved: Moved) : MoveStep

    data class Failed(val why: String) : MoveStep
}

class FromComputer(private val core: MailCore, private val scope: CoroutineScope) {
    private val now = MutableStateFlow<MoveStep>(MoveStep.Scan)
    private var work: Job? = null

    val step: StateFlow<MoveStep> = now.asStateFlow()

    /** There are new accounts, so there is mail to go to. */
    val done: Boolean get() = (now.value as? MoveStep.Done)?.moved?.let { it.added > 0 } ?: false

    /** Nobody touches the phone meanwhile, and a phone that falls asleep hangs up. */
    val needsScreen: Flow<Boolean> = step.map { it !is MoveStep.Done && it !is MoveStep.Failed }

    /** The camera sees the same code many times a second; only the first time counts. */
    fun read(qr: String) {
        if (now.value != MoveStep.Scan) return
        now.value = MoveStep.Connect
        work = scope.launch {
            var link: ComputerLink? = null
            try {
                link = core.scanComputer(qr)
                now.value = MoveStep.Compare(link.code)
                now.value = MoveStep.Done(link.receive())
            } catch (e: CoreException) {
                now.value = MoveStep.Failed(e.message)
            } finally {
                link?.close()
            }
        }
    }

    fun scanAgain() {
        stop()
        now.value = MoveStep.Scan
    }

    /** The user left. */
    fun stop() {
        work?.cancel()
    }
}
