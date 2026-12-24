// The phone's own question for a fingerprint, a face or the PIN. Rustle never sees any of these.
package com.j3vb.rustle

import android.app.Activity
import android.app.KeyguardManager
import android.hardware.biometrics.BiometricManager.Authenticators
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.view.WindowManager

class PhoneLock(private val window: Activity) {
    /** Without a screen lock on the phone there is nothing to ask for. */
    val works: Boolean get() = window.getSystemService(KeyguardManager::class.java).isDeviceSecure

    /** [onNo] gets the reason, or null when the person or the phone only closed the question. */
    fun ask(title: String, onYes: () -> Unit, onNo: (problem: String?, byThePhone: Boolean) -> Unit) {
        val question = BiometricPrompt.Builder(window).setTitle(title)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            question.setAllowedAuthenticators(Authenticators.BIOMETRIC_WEAK or Authenticators.DEVICE_CREDENTIAL)
        } else {
            @Suppress("DEPRECATION")
            question.setDeviceCredentialAllowed(true)
        }
        val answer = object : BiometricPrompt.AuthenticationCallback() {
            override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) = onYes()

            override fun onAuthenticationError(code: Int, message: CharSequence) {
                val byThePhone = code == BiometricPrompt.BIOMETRIC_ERROR_CANCELED
                val closed = byThePhone || code == BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED
                onNo(if (closed) null else message.toString(), byThePhone)
            }
        }
        question.build().authenticate(CancellationSignal(), window.mainExecutor, answer)
    }

    /** The list of open apps shows a picture of each. An older phone then allows no screenshots either. */
    fun hideInOpenApps(hide: Boolean) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            window.setRecentsScreenshotEnabled(!hide)
        } else {
            val secure = WindowManager.LayoutParams.FLAG_SECURE
            window.window.setFlags(if (hide) secure else 0, secure)
        }
    }
}
