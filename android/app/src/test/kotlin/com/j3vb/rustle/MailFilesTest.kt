package com.j3vb.rustle

import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailFile
import com.j3vb.rustle.sample.SampleCore
import java.io.File
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class MailFilesTest {
    @get:Rule val disk = TemporaryFolder()

    private val folder by lazy { File(disk.root, "opened") }

    private class Core(private val works: Boolean = true) : MailCore by SampleCore(1_797_000_000) {
        override suspend fun file(mail: Long, index: Int, to: String) {
            File(to).writeText("$mail $index")
            if (!works) throw CoreException("The connection was lost.")
        }
    }

    private fun named(name: String) = MailFile(2, name, "application/pdf", 10)

    @Test
    fun aFileKeepsItsNameAndMeetsNoOther() = runTest {
        val files = MailFiles(Core(), folder)
        val one = files.fetch(7, named("bill.pdf"))
        val two = files.fetch(8, named("bill.pdf"))
        assertEquals("bill.pdf", one.name)
        assertEquals("7 2", one.readText())
        assertEquals("8 2", two.readText())
        assertNotEquals(one, two)
        files.clear()
        assertFalse(folder.exists())
    }

    @Test
    fun aNameCanNotLeaveTheFolder() = runTest {
        val files = MailFiles(Core(), folder)
        for (name in listOf("../../settings.xml", "..", "/etc/hosts", "..\\up.pdf", "", "a\u0000b.pdf")) {
            val copy = files.fetch(1, named(name)).canonicalFile
            assertEquals(name, folder.canonicalFile, copy.parentFile?.parentFile)
        }
    }

    @Test
    fun aFileThatDidNotComeLeavesNothingBehind() = runTest {
        try {
            MailFiles(Core(works = false), folder).fetch(1, named("bill.pdf"))
            fail("It said nothing.")
        } catch (e: CoreException) {
            assertEquals("The connection was lost.", e.message)
        }
        assertEquals(0, folder.list()!!.size)
    }

    @Test
    fun aLongNameKeepsItsKind() {
        val short = safeName("a".repeat(400) + ".pdf")
        assertTrue(short.endsWith("a.pdf"))
        assertTrue(short.length < 80)
    }

    @Test
    fun theNameShowsTheRealKind() {
        // A sign that turns the text around makes "gnp.exe" look like "exe.png".
        assertEquals("photognp.exe", safeName("photo\u202Egnp.exe"))
    }

    @Test
    fun onlyKnownKindsOpen() {
        for (name in listOf("a.pdf", "A.JPG", "note.txt.", "b.docx")) assertTrue(name, safeToOpen(name))
        for (name in listOf("a.html", "a.pdf.apk", "a.svg", "pdf", "", "a.docm")) assertFalse(name, safeToOpen(name))
    }
}
