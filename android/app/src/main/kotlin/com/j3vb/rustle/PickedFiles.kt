// Files picked on the phone, to send along. Each is copied into the app, because the pick can not be read later.
package com.j3vb.rustle

import android.content.ContentResolver
import android.net.Uri
import android.provider.OpenableColumns
import com.j3vb.rustle.core.DraftFile
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream

class PickedFiles(private val phone: ContentResolver, private val folder: File) {
    fun clear() {
        folder.deleteRecursively()
    }

    /** All of them or none. The message of the exception is for the person. */
    fun copy(uris: List<Uri>): List<DraftFile> {
        val done = mutableListOf<DraftFile>()
        try {
            var room = WriteModel.MOST_BYTES
            for (uri in uris) {
                val file = copy(uri, room)
                done += file
                room -= file.size
            }
            return done
        } catch (e: IOException) {
            done.forEach { file -> file.path?.let { File(it).delete() } }
            throw e
        }
    }

    private fun copy(uri: Uri, room: Long): DraftFile {
        folder.mkdirs()
        // The name on the phone is only shown and sent: it never becomes a path.
        val copy = File.createTempFile("file", null, folder)
        try {
            val input = phone.openInputStream(uri) ?: throw IOException(UNREADABLE)
            input.use { from -> copy.outputStream().use { to -> from.copyAtMost(to, room) } }
            val mime = phone.getType(uri) ?: "application/octet-stream"
            return DraftFile(name(uri), mime, copy.length(), copy.path)
        } catch (e: TooBig) {
            copy.delete()
            throw e
        } catch (_: IOException) {
            copy.delete()
            throw IOException(UNREADABLE)
        } catch (_: SecurityException) {
            copy.delete()
            throw IOException(UNREADABLE)
        }
    }

    private fun name(uri: Uri): String {
        val name = phone.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { row ->
            if (row.moveToFirst()) row.getString(0) else null
        }
        return name?.substringAfterLast('/')?.filterNot(Char::isISOControl)?.ifBlank { null } ?: "file"
    }

    private class TooBig : IOException(WriteModel.TOO_BIG)

    /** Counts what really comes in: the phone does not always know the size. */
    private fun InputStream.copyAtMost(to: OutputStream, most: Long) {
        val block = ByteArray(64 * 1024)
        var total = 0L
        while (true) {
            val got = read(block)
            if (got < 0) return
            total += got
            if (total > most) throw TooBig()
            to.write(block, 0, got)
        }
    }

    companion object {
        const val UNREADABLE = "That file can not be read."
    }
}
