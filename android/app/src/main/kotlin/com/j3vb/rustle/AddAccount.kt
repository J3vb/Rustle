// Adding an account: first choose where the mail is, then only what that needs.
package com.j3vb.rustle

import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.NewAccount
import com.j3vb.rustle.core.Security
import com.j3vb.rustle.core.Server
import com.j3vb.rustle.core.Servers
import com.j3vb.rustle.core.SignInProvider
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** A server as it stands in the form: the port can still be nonsense. */
data class ServerFields(val host: String = "", val port: String = "", val security: Security = Security.Tls) {
    constructor(server: Server) : this(server.host, server.port.toString(), server.security)

    fun read(): Server? {
        val number = port.trim().toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
        val name = host.trim().takeIf { it.isNotEmpty() && it.none(Char::isWhitespace) } ?: return null
        return Server(name, number, security)
    }
}

/** The form for mail with an address and a password. [toString] leaves the password out, for the logs. */
data class AccountForm(
    val address: String = "",
    val password: String = "",
    val name: String = "",
    val incoming: ServerFields = ServerFields(port = "993"),
    val outgoing: ServerFields = ServerFields(port = "465"),
    /** Rustle found the servers that go with the address. */
    val found: Boolean = false,
    /** The server fields are open to type in. */
    val editing: Boolean = false,
    val busy: Boolean = false,
    val error: String? = null,
    /** Gmail with a password made for Rustle, in place of the browser. */
    val appPassword: Boolean = false,
) {
    override fun toString() = "AccountForm(busy=$busy, editing=$editing)"
}

/** [first]: there is no account yet, so there is nothing to go back to. */
class AddAccount(
    private val core: MailCore,
    private val scope: CoroutineScope,
    val first: Boolean,
    private val close: () -> Unit,
    private val say: (String) -> Unit,
) {
    // Null while the choices are on the screen.
    private val fields = MutableStateFlow<AccountForm?>(null)
    private var looking: Job? = null
    private var checking: Job? = null

    private val moving = MutableStateFlow<FromComputer?>(null)
    private val signing = MutableStateFlow<BrowserSignIn?>(null)

    val form: StateFlow<AccountForm?> = fields.asStateFlow()

    /** The screens that get the accounts from the computer, while they are open. */
    val computer: StateFlow<FromComputer?> = moving.asStateFlow()

    /** The screens to sign in to Gmail or Outlook, while they are open. */
    val signIn: StateFlow<BrowserSignIn?> = signing.asStateFlow()

    fun signIn(with: SignInProvider) {
        signing.value = BrowserSignIn(core, scope, with, ::stopSigning) { name ->
            stopSigning()
            close()
            say("$name is added.")
        }
    }

    private fun stopSigning() {
        signing.value?.stop()
        signing.value = null
    }

    fun fromComputer() {
        stopSigning()
        moving.value = FromComputer(core, scope)
    }

    /** The accounts are there. */
    fun ready() {
        stopMoving()
        close()
    }

    private fun stopMoving() {
        moving.value?.stop()
        moving.value = null
    }

    fun otherMail(appPassword: Boolean = false) {
        stopMoving()
        stopSigning()
        fields.value = AccountForm(appPassword = appPassword)
    }

    /** From the form to the choices, from the choices to the mail. */
    fun back() {
        looking?.cancel()
        checking?.cancel()
        when {
            moving.value?.done == true -> ready()
            moving.value != null -> stopMoving()
            signing.value != null -> signing.value?.back()
            fields.value != null -> fields.value = null
            !first -> close()
        }
    }

    fun address(text: String) {
        val old = fields.value ?: return
        if (text == old.address) return
        looking?.cancel()
        if (old.editing) return change { it.copy(address = text) } // Servers typed by hand are kept.
        change { AccountForm(address = text, password = it.password, name = it.name, appPassword = it.appPassword) }
        if (!isAddress(text)) return
        looking = scope.launch {
            delay(TYPING_PAUSE)
            findServers(text.trim())
        }
    }

    private suspend fun findServers(address: String) {
        val found = try {
            core.findServers(address)
        } catch (_: CoreException) {
            null
        }
        fields.update {
            when {
                it == null -> null
                found == null -> it.copy(editing = true)
                else -> it.copy(
                    incoming = ServerFields(found.incoming),
                    outgoing = ServerFields(found.outgoing),
                    found = true,
                )
            }
        }
    }

    fun password(text: String) = change { it.copy(password = text) }

    fun name(text: String) = change { it.copy(name = text) }

    fun editServers() {
        looking?.cancel()
        change { it.copy(editing = true) }
    }

    fun incoming(server: ServerFields) = change { it.copy(incoming = server) }

    fun outgoing(server: ServerFields) = change { it.copy(outgoing = server) }

    fun check() {
        val form = fields.value ?: return
        if (form.busy) return
        looking?.cancel()
        val address = form.address.trim()
        if (!isAddress(address)) return refuse("Enter your mail address.")
        if (form.password.isEmpty()) return refuse("Enter your password.")
        fields.update { it?.copy(busy = true, error = null) }
        checking = scope.launch {
            // Never send the password to the servers of an address that was there before.
            if (!form.found && !form.editing) findServers(address)
            val now = fields.value ?: return@launch
            val incoming = now.incoming.read()
            val outgoing = now.outgoing.read()
            if (incoming == null || outgoing == null) {
                val which = if (incoming == null) "incoming" else "outgoing"
                fields.update { it?.copy(editing = true) }
                return@launch refuse("Fill in the $which server and its port.")
            }
            val name = form.name.trim().ifEmpty { address }
            try {
                core.addAccount(NewAccount(address, form.password, name, Servers(incoming, outgoing)))
                fields.value = null
                close()
                say("$name is added.")
            } catch (e: CoreException) {
                refuse(e.message)
            }
        }
    }

    private fun refuse(why: String) = fields.update { it?.copy(busy = false, error = why) }

    /** Typing takes an old error away. While the login is checked nothing changes. */
    private fun change(new: (AccountForm) -> AccountForm) {
        fields.update { if (it == null || it.busy) it else new(it).copy(error = null) }
    }

    private companion object {
        const val TYPING_PAUSE = 600L
    }
}

fun isAddress(text: String): Boolean {
    val (name, domain) = text.trim().split('@').takeIf { it.size == 2 } ?: return false
    return name.isNotEmpty() && domain.contains('.') && !domain.startsWith('.') && !domain.endsWith('.') &&
        text.trim().none(Char::isWhitespace)
}
