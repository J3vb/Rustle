// What the web view gets when a mail's page asks for something. Everything is answered from
// memory here, so a mail cannot reach the internet, whatever is in it.
package com.j3vb.rustle.mailpage

import com.j3vb.rustle.core.OpenMail
import com.j3vb.rustle.core.Picture

/** Not a real place on the web: every request to it is answered by [MailPage]. */
const val PAGE_ORIGIN = "https://rustle.localhost"
const val PAGE_URL = "$PAGE_ORIGIN/mail"

/** The same policy as `CONTENT_SECURITY_POLICY` in rustle-protocol, sent with the page as a second lock. */
const val PAGE_POLICY =
    "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; font-src data:; " +
        "script-src 'none'; frame-src 'none'; object-src 'none'; media-src 'none'; " +
        "form-action 'none'; base-uri 'none'"

private const val FILE_POLICY = "default-src 'none'; sandbox"

/** Pictures the web view may read. No SVG: that is a page of its own. */
private val PICTURE_TYPES = setOf("image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp")

class Answer(val status: Int, val mime: String, val policy: String, val bytes: ByteArray)

class MailPage(private val mail: OpenMail, private val picture: (request: String) -> Picture?) {

    fun answer(url: String): Answer {
        val asked = url.substringBefore('#')
        if (asked == PAGE_URL) return Answer(200, "text/html", PAGE_POLICY, mail.html.toByteArray())
        val request = asked.removePrefix(PAGE_ORIGIN)
        if (request == asked || !request.startsWith("/pic?")) {
            return Answer(403, "text/plain", FILE_POLICY, ByteArray(0))
        }
        val found = picture(request)
        val mime = found?.mime?.substringBefore(';')?.trim()?.lowercase()
        // A picture that is not there is one see-through dot: no "broken picture" marks.
        if (found == null || mime !in PICTURE_TYPES) return Answer(200, "image/gif", FILE_POLICY, SEE_THROUGH_DOT)
        return Answer(200, mime!!, FILE_POLICY, found.bytes)
    }
}

/** Only ordinary web and mail addresses leave the app, nothing that could start another app. */
fun linkToOpen(url: String): String? =
    url.takeIf { link -> listOf("https://", "http://", "mailto:").any { link.startsWith(it, ignoreCase = true) } }
        ?.takeUnless { it.startsWith(PAGE_ORIGIN, ignoreCase = true) }

internal val SEE_THROUGH_DOT: ByteArray =
    "47494638396101000100800000000000ffffff21f90401000000002c00000000010001000002024401003b"
        .chunked(2).map { it.toInt(16).toByte() }.toByteArray()
