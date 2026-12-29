// The look for new mail while Rustle is closed. Android runs it about every 15 minutes, later
// when the phone saves its battery.
package com.j3vb.rustle

import android.content.Context
import android.util.Log
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.SharedCore
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.withTimeoutOrNull

private const val WORK = "new-mail"
private const val MINUTES = 15L

/** Android stops a check after 10 minutes, so stop well before that. */
private const val LONGEST_MILLIS = 5 * 60_000L

fun scheduleMailCheck(context: Context, on: Boolean) {
    val work = WorkManager.getInstance(context)
    if (!on) {
        work.cancelUniqueWork(WORK)
        return
    }
    val request = PeriodicWorkRequestBuilder<MailCheckWorker>(MINUTES, TimeUnit.MINUTES)
        .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
        .build()
    work.enqueueUniquePeriodicWork(WORK, ExistingPeriodicWorkPolicy.KEEP, request)
}

class MailCheckWorker(context: Context, params: WorkerParameters) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        checkOnce(applicationContext, cores)
        // Also after a failure: the next round tries again.
        return Result.success()
    }
}

internal suspend fun checkOnce(context: Context, cores: SharedCore) {
    val core = cores.hold(context)
    try {
        val done = withTimeoutOrNull(LONGEST_MILLIS) { core.checkMail() }
        if (done == null) Log.w("Rustle", "The check for new mail took too long.")
    } catch (e: CoreException) {
        Log.w("Rustle", "The check for new mail failed: ${e.message}")
    } finally {
        cores.release()
    }
}
