// Gives a file of a mail to another app, or puts it in a folder of the phone.
package com.j3vb.rustle

import android.content.ClipData
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import java.io.File
import java.io.IOException

/** Shows [file] in the app for its kind. That app may read this one file and nothing else. */
fun viewIntent(context: Context, file: File): Intent =
    Intent(Intent.ACTION_VIEW)
        .setDataAndType(address(context, file), kindOf(file.name))
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)

fun shareIntent(context: Context, file: File): Intent {
    val address = address(context, file)
    val send = Intent(Intent.ACTION_SEND)
        .setType(kindOf(file.name))
        .putExtra(Intent.EXTRA_STREAM, address)
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    // The list of apps shows the name with this, and passes the right to read on.
    send.clipData = ClipData.newRawUri(file.name, address)
    return Intent.createChooser(send, null)
}

/** Android shows what it is about to install and asks. The first time it also asks to let Rustle do this. */
fun installIntent(context: Context, apk: File): Intent =
    Intent(Intent.ACTION_VIEW)
        .setDataAndType(address(context, apk), "application/vnd.android.package-archive")
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)

private fun address(context: Context, file: File): Uri =
    FileProvider.getUriForFile(context, "${context.packageName}.files", file)

/** Goes by the name, as [safeToOpen] does. What the mail says it is can be a lie. */
fun kindOf(name: String): String =
    MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase())
        ?: "application/octet-stream"

/** The message of the exception is for the person. */
fun saveTo(phone: ContentResolver, file: File, place: Uri) {
    try {
        val to = phone.openOutputStream(place, "wt") ?: throw IOException()
        to.use { file.inputStream().use { from -> from.copyTo(it) } }
    } catch (_: IOException) {
        throw IOException(NOT_SAVED)
    } catch (_: SecurityException) {
        throw IOException(NOT_SAVED)
    }
}

/** The phone makes the file as soon as the place is chosen. Without its contents it must not stay. */
fun takeAway(phone: ContentResolver, place: Uri) {
    try {
        DocumentsContract.deleteDocument(phone, place)
    } catch (_: Exception) {
        // Not every place on the phone can delete. Then an empty file stays, and the notice says it was not saved.
    }
}

private const val NOT_SAVED = "The file could not be saved there."
