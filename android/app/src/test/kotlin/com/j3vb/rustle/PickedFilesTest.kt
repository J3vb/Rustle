package com.j3vb.rustle

import android.net.Uri
import java.io.ByteArrayInputStream
import java.io.File
import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf

@RunWith(RobolectricTestRunner::class)
class PickedFilesTest {
    private val app = RuntimeEnvironment.getApplication()
    private val phone = app.contentResolver
    private val folder = File(app.cacheDir, "picked")
    private val picked = PickedFiles(phone, folder)

    private fun file(name: String, bytes: ByteArray): Uri {
        val uri = Uri.parse("content://made.up/$name")
        shadowOf(phone).registerInputStream(uri, ByteArrayInputStream(bytes))
        return uri
    }

    @Test
    fun aPickedFileIsCopiedIntoTheApp() {
        val file = picked.copy(listOf(file("a", "hello".toByteArray()))).single()
        assertEquals("hello", File(file.path!!).readText())
        assertEquals(5, file.size)
        assertEquals(folder, File(file.path).parentFile)
        picked.clear()
        assertEquals(false, folder.exists())
    }

    @Test
    fun filesThatAreTooBigTogetherLeaveNothingBehind() {
        val half = ByteArray((WriteModel.MOST_BYTES / 2 + 1).toInt())
        val error = assertThrows(IOException::class.java) { picked.copy(listOf(file("a", half), file("b", half))) }
        assertEquals(WriteModel.TOO_BIG, error.message)
        assertEquals(0, folder.list()!!.size)
    }
}
