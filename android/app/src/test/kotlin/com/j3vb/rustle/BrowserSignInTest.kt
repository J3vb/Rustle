package com.j3vb.rustle

import com.j3vb.rustle.core.SignInProvider
import com.j3vb.rustle.sample.SampleCore
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class BrowserSignInTest {
    private fun test(body: suspend TestScope.(AppModel) -> Unit) =
        runTest(UnconfinedTestDispatcher()) { body(AppModel(SampleCore(1_797_000_000), backgroundScope)) }

    private fun AppModel.signIn(with: SignInProvider): BrowserSignIn {
        addAccount()
        adding.value!!.signIn(with)
        return adding.value!!.signIn.value!!
    }

    private fun BrowserSignIn.key() {
        typeKey()
        clientId("made up")
        clientSecret("x")
        saveKey()
    }

    private val BrowserSignIn.now get() = form.value

    @Test
    fun theKeyIsAskedOnce() = test { model ->
        val first = model.signIn(SignInProvider.Google)
        assertEquals(SignInStep.NeedsKey, first.now.step)
        first.key()
        assertEquals(SignInStep.Address, first.now.step)
        assertEquals("", first.now.clientSecret)
        assertEquals(SignInStep.Address, model.signIn(SignInProvider.Google).now.step)
        assertEquals(SignInStep.NeedsKey, model.signIn(SignInProvider.Microsoft).now.step)
    }

    @Test
    fun onlyGoogleNeedsASecret() = test { model ->
        val google = model.signIn(SignInProvider.Google)
        google.typeKey()
        google.clientId("made up")
        google.saveKey()
        assertEquals("Fill in the client secret.", google.now.error)
        val microsoft = model.signIn(SignInProvider.Microsoft)
        microsoft.typeKey()
        microsoft.clientId("made up")
        microsoft.saveKey()
        assertEquals(SignInStep.Address, microsoft.now.step)
    }

    @Test
    fun theAccountIsThereAfterTheBrowser() = test { model ->
        val page = model.signIn(SignInProvider.Google)
        page.key()
        page.openBrowser()
        assertEquals("Enter your mail address.", page.now.error)
        page.address("sam@example.com")
        page.name("Sam")
        page.openBrowser()
        assertEquals(SignInStep.Browser, page.now.step)
        advanceTimeBy(4_000)
        assertNull(model.adding.value)
        val account = model.accounts.value!!.last()
        assertEquals("Sam", account.name)
        assertFalse(account.password)
    }

    @Test
    fun aRefusedSignInGoesBackToTheAddressAndSaysWhy() = test { model ->
        val page = model.signIn(SignInProvider.Google)
        page.key()
        page.address("wrong@example.com")
        page.openBrowser()
        advanceTimeBy(4_000)
        assertEquals(SignInStep.Address, page.now.step)
        assertEquals("Google did not let this address sign in.", page.now.error)
    }

    @Test
    fun goingBackGivesUpTheSignIn() = test { model ->
        val page = model.signIn(SignInProvider.Google)
        page.key()
        page.address("sam@example.com")
        page.openBrowser()
        model.adding.value!!.back()
        assertEquals(SignInStep.Address, page.now.step)
        advanceTimeBy(4_000)
        assertEquals(3, model.accounts.value!!.size)
        assertNotNull(model.adding.value)
    }

    @Test
    fun openingTheBrowserAgainAddsOneAccount() = test { model ->
        val page = model.signIn(SignInProvider.Google)
        page.key()
        page.address("sam@example.com")
        page.openBrowser()
        advanceTimeBy(1_000)
        page.openBrowser()
        advanceTimeBy(8_000)
        assertEquals(4, model.accounts.value!!.size)
    }

    @Test
    fun theOtherWaysLeaveTheSignIn() = test { model ->
        model.signIn(SignInProvider.Google)
        val add = model.adding.value!!
        add.otherMail(appPassword = true)
        assertNull(add.signIn.value)
        add.address("sam@example.com")
        assertTrue(add.form.value!!.appPassword)
        add.back()
        add.signIn(SignInProvider.Google)
        add.fromComputer()
        assertNull(add.signIn.value)
        assertNotNull(add.computer.value)
    }

    @Test
    fun theKeyIsNotInTheTextOfTheForm() {
        val form = SignInForm(SignInProvider.Google, clientId = "made up", clientSecret = "secret")
        assertFalse("secret" in form.toString() || "made up" in form.toString())
    }
}
