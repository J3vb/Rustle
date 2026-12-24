// The files of a mail, on their way to another app or to a folder of the phone.
package com.j3vb.rustle

import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailFile
import java.io.File
import java.util.UUID
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

class MailFiles(
    private val core: MailCore,
    private val folder: File,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) {
    fun clear() {
        folder.deleteRecursively()
    }

    /**
     * A copy in a folder of its own, so two files with one name do not meet. It stays until the app starts again:
     * nobody tells when the other app is done with it.
     */
    suspend fun fetch(mail: Long, file: MailFile): File = withContext(io) {
        val own = File(folder, UUID.randomUUID().toString())
        own.mkdirs()
        val copy = File(own, safeName(file.name))
        try {
            core.file(mail, file.index, copy.path)
            copy
        } catch (e: Exception) {
            own.deleteRecursively()
            throw e
        }
    }
}

/** The sender chose the name, and here it becomes a path: only its last part, without signs that mean something. */
fun safeName(name: String): String {
    val clean = name.substringAfterLast('/').substringAfterLast('\\')
        .filterNot { it.isISOControl() || it.category == CharCategory.FORMAT || it in "<>:\"|?*" }
        .trim()
        .trimStart('.')
    if (clean.isEmpty()) return "file"
    // Most phones allow 255 bytes. The end stays, because it says what kind of file it is.
    val end = clean.substringAfterLast('.', "").let { if (it.isEmpty() || it.length > 10) "" else ".$it" }
    return clean.removeSuffix(end).take(60) + end
}

/** The kinds that open with their app, the same as on the desktop. A list of bad kinds always misses some. */
fun safeToOpen(name: String): Boolean = name.trimEnd('.', ' ').substringAfterLast('.', "").trim().lowercase() in SAFE

private val SAFE = setOf(
    "pdf", "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "txt", "csv", "ics",
    "vcf", "eml", "docx", "xlsx", "pptx", "odt", "ods", "odp", "zip", "mp3", "m4a", "wav", "mp4", "mov",
)
