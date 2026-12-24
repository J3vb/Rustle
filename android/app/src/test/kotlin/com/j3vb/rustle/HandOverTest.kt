package com.j3vb.rustle

import android.content.Intent
import android.net.Uri
import androidx.core.content.FileProvider
import java.io.ByteArrayOutputStream
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf

/** Each test has a cache folder of its own, but the provider remembers the one of the first test. */
internal fun forgetFolders() {
    val known = FileProvider::class.java.getDeclaredField("sCache").apply { isAccessible = true }
    (known.get(null) as MutableMap<*, *>).clear()
}

@RunWith(RobolectricTestRunner::class)
class HandOverTest {
    private val app = RuntimeEnvironment.getApplication()

    @Before
    fun otherFolders() = forgetFolders()

    private fun file(place: File) = place.apply {
        parentFile!!.mkdirs()
        writeText("hello")
    }

    private val bill get() = file(File(app.cacheDir, "opened/one/bill.txt"))

    @Test
    fun theOtherAppMayReadThisFileOnly() {
        val intent = viewIntent(app, bill)
        assertEquals("content", intent.data!!.scheme)
        assertEquals("${app.packageName}.files", intent.data!!.authority)
        assertEquals(Intent.FLAG_GRANT_READ_URI_PERMISSION, intent.flags)
        assertEquals("hello", app.contentResolver.openInputStream(intent.data!!)!!.reader().readText())
    }

    @Test
    fun aFileOutsideTheFolderIsNeverHandedOver() {
        val secret = file(File(app.filesDir, "mail.db"))
        assertThrows(IllegalArgumentException::class.java) { viewIntent(app, secret) }
        assertThrows(IllegalArgumentException::class.java) { shareIntent(app, secret) }
    }

    @Test
    fun savingWritesTheWholeFile() {
        val place = Uri.parse("content://made.up/place")
        val written = ByteArrayOutputStream()
        shadowOf(app.contentResolver).registerOutputStream(place, written)
        saveTo(app.contentResolver, bill, place)
        assertEquals("hello", written.toString())
    }

    @Test
    fun anUnknownKindHasNoApp() = assertEquals("application/octet-stream", kindOf("part.nobodyknows"))
}
