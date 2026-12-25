// The updates of this phone: the Rust core finds and downloads the APK, Android says what is in it.
package com.j3vb.rustle.core

import android.content.Context
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import com.j3vb.rustle.Updater
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.rustle_mobile.downloadUpdate
import uniffi.rustle_mobile.findUpdate
import uniffi.rustle_mobile.CoreException as RustException

/** What an APK says about itself. [signers] is empty when Android could not read them. */
data class ApkFacts(val app: String, val number: Long, val signers: Set<String>)

/** Why [apk] may not be installed over [own], or null when it may. */
fun wrongWith(apk: ApkFacts?, own: ApkFacts): String? = when {
    apk == null -> "The download is not an app. Try again."
    apk.app != own.app -> "The download is another app, so it is not installed."
    apk.number <= own.number -> "The download is not newer than this Rustle."
    // Android refuses another key too. This says so before it gets that far.
    apk.signers.isNotEmpty() && own.signers.isNotEmpty() && apk.signers != own.signers ->
        "The download is not signed with Rustle's key, so it is not installed."
    else -> null
}

/** Where the download waits. `handed_over.xml` lets Android's installer read this folder. */
fun updateFile(context: Context) = File(context.cacheDir, "update/rustle.apk")

class PhoneUpdater(context: Context) : Updater {
    private val app = context.applicationContext

    // A test build is another app, which no release can replace.
    private val testBuild = app.packageName.endsWith(".debug")

    private val version get() = app.packageManager.getPackageInfo(app.packageName, 0).versionName.orEmpty()

    // Loading the library and reading an APK take time: never on the thread that draws.
    override suspend fun find(): String? = withContext(Dispatchers.IO) {
        if (testBuild) return@withContext null
        NativeInit.load(app)
        ask { findUpdate(version) }
    }

    override suspend fun download(version: String) = withContext(Dispatchers.IO) {
        val file = updateFile(app)
        NativeInit.load(app)
        ask { downloadUpdate(this@PhoneUpdater.version, version, file.path) }
        val wrong = wrongWith(
            facts(app.packageManager.getPackageArchiveInfo(file.path, FLAGS)),
            facts(app.packageManager.getPackageInfo(app.packageName, FLAGS)) ?: throw CoreException("Try again."),
        )
        if (wrong != null) {
            file.delete()
            throw CoreException(wrong)
        }
    }

    private suspend fun <T> ask(question: suspend () -> T): T =
        try {
            question()
        } catch (e: RustException.Failed) {
            throw CoreException(e.reason)
        }
}

@Suppress("DEPRECATION")
private const val FLAGS = PackageManager.GET_SIGNING_CERTIFICATES or PackageManager.GET_SIGNATURES

@Suppress("DEPRECATION")
private fun facts(info: PackageInfo?): ApkFacts? = info?.let {
    // Some versions of Android leave the newer field empty for a file that is not installed.
    val signers = it.signingInfo?.apkContentsSigners ?: it.signatures
    ApkFacts(it.packageName, it.longVersionCode, signers.orEmpty().map { key -> key.toCharsString() }.toSet())
}
