package com.j3vb.rustle

import com.j3vb.rustle.core.ApkFacts
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.wrongWith
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

private class FakeUpdater(var newest: String? = "0.7.0") : Updater {
    var offline = false
    var broken: String? = null
    var looks = 0
    val downloaded = mutableListOf<String>()

    override suspend fun find(): String? {
        looks++
        if (offline) throw CoreException("No internet.")
        return newest
    }

    override suspend fun download(version: String) {
        broken?.let { throw CoreException(it) }
        downloaded += version
    }
}

class UpdateModelTest {
    private var time = 0L
    private val web = FakeUpdater()
    private val settings = SettingsModel(InMemory())

    private fun test(body: suspend TestScope.(UpdateModel) -> Unit) =
        runTest(UnconfinedTestDispatcher()) { body(UpdateModel(web, backgroundScope, settings) { time }) }

    @Test
    fun itLooksByItselfOnceADayAndDownloadsNothingUnasked() = test { model ->
        model.lookByItself()
        model.lookByItself()
        assertEquals(1, web.looks)
        time += 24 * 60 * 60 * 1000L
        model.lookByItself()
        assertEquals(2, web.looks)
        assertEquals(Update.Found("0.7.0"), model.state.value)
        assertEquals(emptyList<String>(), web.downloaded)
    }

    @Test
    fun onlyWhenIAskMeansExactlyThat() = test { model ->
        settings.updatesByThemselves(false)
        model.lookByItself()
        assertEquals(0, web.looks)
        model.check()
        assertEquals(Update.Found("0.7.0"), model.state.value)
    }

    @Test
    fun onlyALookThatWasAskedForSaysThatItFailed() = test { model ->
        web.offline = true
        model.lookByItself()
        assertEquals(Update.Unknown, model.state.value)
        model.check()
        assertEquals(Update.CheckFailed("No internet."), model.state.value)
    }

    @Test
    fun laterHidesTheCardUntilTheNextStep() = test { model ->
        model.check()
        model.later()
        assertEquals(model.state.value, model.hidden.value)
        model.download()
        assertEquals(Update.Ready("0.7.0"), model.state.value)
        assertNull(model.hidden.value)
    }

    @Test
    fun aDownloadThatFailsSaysWhyAndOffersTheNewestOne() = test { model ->
        model.check()
        web.broken = "That did not work."
        web.newest = "0.8.0"
        model.download()
        assertEquals(Update.Found("0.8.0", "That did not work."), model.state.value)
    }

    @Test
    fun onlyANewerRustleWithTheSameKeyMayBeInstalled() {
        val own = ApkFacts("com.j3vb.rustle", 6000, setOf("key"))
        assertNull(wrongWith(own.copy(number = 7000), own))
        assertNull("Android checks the key itself", wrongWith(own.copy(number = 7000, signers = emptySet()), own))
        assertNotNull(wrongWith(null, own))
        assertNotNull(wrongWith(own, own))
        assertNotNull(wrongWith(own.copy(app = "com.evil", number = 7000), own))
        assertNotNull(wrongWith(own.copy(number = 7000, signers = setOf("other")), own))
    }
}
