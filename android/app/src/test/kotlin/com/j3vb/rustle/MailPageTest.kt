package com.j3vb.rustle

import com.j3vb.rustle.core.OpenMail
import com.j3vb.rustle.core.Picture
import com.j3vb.rustle.mailpage.MailPage
import com.j3vb.rustle.mailpage.PAGE_ORIGIN
import com.j3vb.rustle.mailpage.PAGE_POLICY
import com.j3vb.rustle.mailpage.PAGE_URL
import com.j3vb.rustle.mailpage.linkToOpen
import com.j3vb.rustle.sample.SampleCore
import java.io.File
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class MailPageTest {
    private val mail: OpenMail = runBlocking { SampleCore(1_797_000_000).open(1) }
    private val png = byteArrayOf(1, 2, 3)

    @Test
    fun thePageItselfComesWithThePolicy() {
        val answer = MailPage(mail) { null }.answer(PAGE_URL)
        assertEquals(200, answer.status)
        assertEquals(mail.html, String(answer.bytes))
        assertEquals(PAGE_POLICY, answer.policy)
    }

    @Test
    fun aPictureComesFromTheCore() {
        val asked = mutableListOf<String>()
        val page = MailPage(mail) {
            asked += it
            Picture("Image/PNG; name=x", png)
        }
        val answer = page.answer("$PAGE_ORIGIN/pic?src=cid%3Alogo#part")
        assertEquals(listOf("/pic?src=cid%3Alogo"), asked)
        assertEquals("image/png", answer.mime)
        assertArrayEquals(png, answer.bytes)
    }

    @Test
    fun aPictureThatIsNotAllowedIsASeeThroughDot() {
        for (picture in listOf(null, Picture("image/svg+xml", png), Picture("text/html", png))) {
            val answer = MailPage(mail) { picture }.answer("$PAGE_ORIGIN/pic?src=x")
            assertEquals("image/gif", answer.mime)
            assertEquals("GIF89a", String(answer.bytes, 0, 6))
            assertEquals(43, answer.bytes.size)
        }
    }

    @Test
    fun nothingElseIsAnswered() {
        val page = MailPage(mail) { error("the core must not be asked") }
        for (url in listOf(
            "https://tracker.example/pic?src=x",
            "https://rustle.localhost.tracker.example/pic?src=x",
            "https://rustle.localhost@tracker.example/pic?src=x",
            "http://rustle.localhost/mail",
            "$PAGE_ORIGIN/other",
            "$PAGE_ORIGIN/picture?src=x",
            "file:///data/data/com.j3vb.rustle/files/mail.db",
            "content://contacts",
        )) {
            val answer = page.answer(url)
            assertEquals(url, 403, answer.status)
            assertEquals(url, 0, answer.bytes.size)
        }
    }

    @Test
    fun onlyWebAndMailLinksLeaveTheApp() {
        for (url in listOf("https://kade.example/track", "HTTP://kade.example", "mailto:lotte@example.com")) {
            assertEquals(url, linkToOpen(url))
        }
        for (url in listOf("intent://x#Intent;end", "file:///x", "content://x", "tel:112", "javascript:1", PAGE_URL)) {
            assertNull(url, linkToOpen(url))
        }
    }

    /** The desktop and the phone lock a mail's page in the same way. */
    @Test
    fun thePolicyIsTheOneOfTheRustSide() {
        val rust = File("../../crates/protocol/src/original.rs").readText()
            .substringAfter("pub const CONTENT_SECURITY_POLICY: &str = \"").substringBefore("\";")
            .replace(Regex("\\\\\\s+"), "")
        assertTrue(rust.startsWith("default-src 'none'"))
        assertEquals(rust, PAGE_POLICY)
    }
}
