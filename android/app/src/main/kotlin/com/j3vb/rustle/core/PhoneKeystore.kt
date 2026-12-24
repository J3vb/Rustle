// What the Rust core keeps secret (the key of its store, account passwords), sealed with a key
// that lives in the Android Keystore and never leaves the phone.
package com.j3vb.rustle.core

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import uniffi.rustle_mobile.PhoneSecrets

private const val PROVIDER = "AndroidKeyStore"
private const val ALIAS = "rustle-secrets"
private const val SHAPE = "AES/GCM/NoPadding"
private const val IV_BYTES = 12

class PhoneKeystore(context: Context) : PhoneSecrets {
    private val kept = context.getSharedPreferences("secrets", Context.MODE_PRIVATE)

    /** A failure is thrown, never "nothing there": the core would make a new store key and lose the mail. */
    @Synchronized
    override fun read(name: String): String? {
        val sealed = kept.getString(name, null) ?: return null
        val bytes = Base64.decode(sealed, Base64.NO_WRAP)
        val cipher = Cipher.getInstance(SHAPE)
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes, 0, IV_BYTES))
        cipher.updateAAD(name.toByteArray())
        return String(cipher.doFinal(bytes, IV_BYTES, bytes.size - IV_BYTES))
    }

    @Synchronized
    override fun write(name: String, value: String) {
        val cipher = Cipher.getInstance(SHAPE)
        cipher.init(Cipher.ENCRYPT_MODE, key())
        cipher.updateAAD(name.toByteArray())
        val bytes = cipher.iv + cipher.doFinal(value.toByteArray())
        val written = kept.edit().putString(name, Base64.encodeToString(bytes, Base64.NO_WRAP)).commit()
        check(written) { "The phone could not store a password." }
    }

    @Synchronized
    override fun remove(name: String) {
        check(kept.edit().remove(name).commit()) { "The phone could not forget a password." }
    }

    private fun key(): SecretKey {
        val store = KeyStore.getInstance(PROVIDER).apply { load(null) }
        (store.getKey(ALIAS, null) as SecretKey?)?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, PROVIDER)
        generator.init(
            KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build(),
        )
        return generator.generateKey()
    }
}
