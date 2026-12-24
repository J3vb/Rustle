// Signing in to Gmail or Outlook: first the user's own key, then the address, then the browser.
package com.j3vb.rustle

import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.SignInProvider
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

enum class SignInStep {
    /** Looking whether the key is there. */
    Looking,

    /** How to get the key. */
    NeedsKey,
    TypeKey,
    Address,

    /** The user is in the browser. */
    Browser,
}

/** [toString] leaves the key out, for the logs. */
data class SignInForm(
    val with: SignInProvider,
    val step: SignInStep = SignInStep.Looking,
    val address: String = "",
    val name: String = "",
    val clientId: String = "",
    val clientSecret: String = "",
    val error: String? = null,
) {
    override fun toString() = "SignInForm($with, $step)"
}

class BrowserSignIn(
    private val core: MailCore,
    private val scope: CoroutineScope,
    with: SignInProvider,
    private val leave: () -> Unit,
    /** Called with the name of the account. */
    private val added: (String) -> Unit,
) {
    private val now = MutableStateFlow(SignInForm(with))
    private var work: Job? = null

    val form: StateFlow<SignInForm> = now.asStateFlow()

    init {
        start {
            val step = if (core.hasSignInIds(with)) SignInStep.Address else SignInStep.NeedsKey
            now.update { it.copy(step = step) }
        }
    }

    fun typeKey() = go(SignInStep.TypeKey)

    fun clientId(text: String) = now.update { it.copy(clientId = text, error = null) }

    fun clientSecret(text: String) = now.update { it.copy(clientSecret = text, error = null) }

    fun address(text: String) = now.update { it.copy(address = text, error = null) }

    fun name(text: String) = now.update { it.copy(name = text, error = null) }

    fun saveKey() {
        val form = now.value
        val id = form.clientId.trim()
        val secret = form.clientSecret.trim().takeIf { form.with == SignInProvider.Google }
        if (id.isEmpty()) return refuse("Fill in the client id.")
        if (secret != null && secret.isEmpty()) return refuse("Fill in the client secret.")
        start {
            core.saveSignInIds(form.with, id, secret)
            now.update { it.copy(step = SignInStep.Address, clientId = "", clientSecret = "", error = null) }
        }
    }

    /** Also opens the browser again: the last try is given up. */
    fun openBrowser() {
        val form = now.value
        val address = form.address.trim()
        if (!isAddress(address)) return refuse("Enter your mail address.")
        val name = form.name.trim().ifEmpty { address }
        go(SignInStep.Browser)
        start {
            try {
                core.addSignedIn(form.with, address, name)
            } catch (e: CoreException) {
                go(SignInStep.Address)
                throw e
            }
            added(name)
        }
    }

    fun back() = when (now.value.step) {
        SignInStep.Browser -> {
            work?.cancel()
            go(SignInStep.Address)
        }
        SignInStep.TypeKey -> go(SignInStep.NeedsKey)
        SignInStep.Looking, SignInStep.NeedsKey, SignInStep.Address -> leave()
    }

    fun stop() {
        work?.cancel()
    }

    private fun go(step: SignInStep) = now.update { it.copy(step = step, error = null) }

    private fun refuse(why: String) = now.update { it.copy(error = why) }

    private fun start(action: suspend () -> Unit) {
        work?.cancel()
        work = scope.launch {
            try {
                action()
            } catch (e: CoreException) {
                refuse(e.message)
            }
        }
    }
}
