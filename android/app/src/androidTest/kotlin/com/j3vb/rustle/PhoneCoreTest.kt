package com.j3vb.rustle

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.phoneCore
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith

/** The Rust core on a real phone: the library, the certificate checker, the Keystore and the encrypted store. */
@RunWith(AndroidJUnit4::class)
class PhoneCoreTest {
    @Test
    fun anEmptyMailboxOpensAndAnswers() = runBlocking {
        val core = phoneCore(InstrumentationRegistry.getInstrumentation().targetContext)
        withTimeout(60_000) {
            assertEquals(emptyList<Any>(), core.accounts.first())
            assertEquals(0, core.mails(null, MailFilter.All, 10).first().rows.size)
            core.keepSearch("bike")
            assertEquals(listOf("bike"), core.recentSearches.first())
            val refused = runCatching { core.newDraft(null) }.exceptionOrNull() as CoreException
            assertEquals("Add an account first.", refused.message)
            core.shutdown()
        }
    }
}
