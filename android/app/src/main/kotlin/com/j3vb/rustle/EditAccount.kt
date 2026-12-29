// The page of one account: its name, colour, password and servers, and taking it off the phone.
package com.j3vb.rustle

import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.AccountColour
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.Servers
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class ServerPair(val incoming: ServerFields, val outgoing: ServerFields)

/** [toString] leaves the password out, for the logs. */
data class EditForm(
    val name: String,
    val signature: String = "",
    val password: String = "",
    /** The page with the servers, while it is open. */
    val servers: ServerPair? = null,
    /** The question before the account goes. */
    val asking: Boolean = false,
    val busy: Boolean = false,
    val error: String? = null,
    /** Goes up after a sign-in: the password field starts again, empty. */
    val signedIn: Int = 0,
) {
    override fun toString() = "EditForm(busy=$busy, asking=$asking)"
}

/** [account] is as it was when its page opened. [gone] is called once it is off the phone. */
class EditAccount(
    private val core: MailCore,
    private val scope: CoroutineScope,
    val account: Account,
    private val close: () -> Unit,
    private val gone: (Account) -> Unit,
    private val say: (String) -> Unit,
) {
    private val fields = MutableStateFlow(EditForm(account.name, account.signature))
    private var kept = account.name
    private var keptSignature = account.signature
    private var typing: Job? = null
    private var signing: Job? = null
    private var checking: Job? = null

    val form: StateFlow<EditForm> = fields.asStateFlow()

    fun name(text: String) {
        fields.update { it.copy(name = text) }
        typing?.cancel()
        typing = scope.launch {
            delay(TYPING_PAUSE)
            keepName()
        }
    }

    /** An empty name is not kept. */
    private fun keepName() {
        val name = fields.value.name.trim()
        if (name.isEmpty() || name == kept) return
        kept = name
        attempt { core.setName(account.id, name) }
    }

    fun signature(text: String) {
        fields.update { it.copy(signature = text) }
        signing?.cancel()
        signing = scope.launch {
            delay(TYPING_PAUSE)
            keepSignature()
        }
    }

    private fun keepSignature() {
        val text = fields.value.signature.trim()
        if (text == keptSignature) return
        keptSignature = text
        attempt { core.setSignature(account.id, text) }
    }

    /** The app goes to the background, and the phone may end it there. */
    fun keepNow() {
        typing?.cancel()
        signing?.cancel()
        keepName()
        keepSignature()
    }

    fun colour(colour: AccountColour) = attempt { core.setColour(account.id, colour) }

    fun password(text: String) = change { it.copy(password = text) }

    fun openServers() {
        val now = account.servers ?: return
        change { it.copy(servers = ServerPair(ServerFields(now.incoming), ServerFields(now.outgoing))) }
    }

    fun incoming(server: ServerFields) = change { it.copy(servers = it.servers?.copy(incoming = server)) }

    fun outgoing(server: ServerFields) = change { it.copy(servers = it.servers?.copy(outgoing = server)) }

    fun signIn() {
        val form = fields.value
        if (form.busy) return
        val servers = form.servers?.let {
            val incoming = it.incoming.read() ?: return refuse("Fill in the incoming server and its port.")
            val outgoing = it.outgoing.read() ?: return refuse("Fill in the outgoing server and its port.")
            Servers(incoming, outgoing)
        }
        if (form.password.isEmpty()) return refuse("Enter your password.")
        work {
            core.signIn(account.id, form.password, servers)
            fields.update { EditForm(it.name, it.signature, signedIn = it.signedIn + 1) }
            say("Signed in.")
            // The page still has the old servers.
            if (servers != null) leave()
        }
    }

    fun askToRemove() = change { it.copy(asking = true) }

    fun keep() = change { it.copy(asking = false) }

    fun remove() {
        if (fields.value.busy) return
        typing?.cancel()
        signing?.cancel()
        work {
            core.removeAccount(account.id)
            gone(account)
        }
    }

    /** From the question or the servers to the page, from the page to the accounts. */
    fun back() {
        val now = fields.value
        when {
            // Taking an account away cannot be stopped halfway.
            now.asking && now.busy -> Unit
            now.asking -> keep()
            now.servers != null -> {
                checking?.cancel()
                fields.update { EditForm(it.name, it.signature, signedIn = it.signedIn + 1) }
            }
            else -> {
                checking?.cancel()
                leave()
            }
        }
    }

    private fun leave() {
        keepNow()
        close()
    }

    private fun work(action: suspend () -> Unit) {
        fields.update { it.copy(busy = true, error = null) }
        checking = scope.launch {
            try {
                action()
            } catch (e: CoreException) {
                refuse(e.message)
            }
        }
    }

    private fun attempt(action: suspend () -> Unit) {
        scope.launch {
            try {
                action()
            } catch (e: CoreException) {
                say(e.message)
            }
        }
    }

    private fun refuse(why: String) = fields.update { it.copy(busy = false, error = why) }

    /** Typing takes an old error away. While the login is checked nothing changes. */
    private fun change(new: (EditForm) -> EditForm) =
        fields.update { if (it.busy) it else new(it).copy(error = null) }

    private companion object {
        const val TYPING_PAUSE = 600L
    }
}
