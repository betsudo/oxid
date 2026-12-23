// SPDX-License-Identifier: Apache-2.0

package io.medianox.oxid.mobile

import android.app.Activity
import android.app.AlertDialog
import android.content.DialogInterface
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.text.InputFilter
import android.text.InputType
import android.util.AtomicFile
import android.view.View
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import java.io.File
import java.io.FileNotFoundException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal class PreprodAccess(private val activity: Activity) {
    private var prompt: AlertDialog? = null

    fun present() {
        if (activity.isFinishing || activity.isDestroyed || prompt != null) return
        val field = EditText(activity).apply {
            isSingleLine = true
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            isSaveEnabled = false
            filters = arrayOf(InputFilter.LengthFilter(MAX_LENGTH))
            contentDescription = "Blockfrost PreProd project ID"
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
                imeOptions = imeOptions or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
            }
        }
        val dialog = AlertDialog.Builder(activity)
            .setTitle("PreProd network access")
            .setMessage("Enter the Blockfrost project ID for Midnight PreProd.")
            .setView(field)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Save", null)
            .create()
        dialog.setOnDismissListener {
            field.text.clear()
            prompt = null
        }
        val secureFlag = WindowManager.LayoutParams.FLAG_SECURE
        if ((activity.window.attributes.flags and secureFlag) != 0) {
            checkNotNull(dialog.window).addFlags(secureFlag)
        }
        dialog.show()
        prompt = dialog
        val save = dialog.getButton(DialogInterface.BUTTON_POSITIVE)
        save.setOnClickListener {
            val input = field.text
            if (!valid(input)) {
                field.error = "Check the Midnight PreProd project ID."
                return@setOnClickListener
            }
            val bytes = ByteArray(input.length) { input[it].code.toByte() }
            input.clear()
            save.isEnabled = false
            Thread({
                val saved = try {
                    store(bytes)
                    true
                } catch (_: Exception) {
                    false
                } finally {
                    bytes.fill(0)
                }
                activity.runOnUiThread {
                    if (!dialog.isShowing) return@runOnUiThread
                    if (saved) dialog.dismiss()
                    else {
                        field.error = "PreProd access could not be saved. Try again."
                        save.isEnabled = true
                    }
                }
            }, "oxid-preprod-access").start()
        }
    }

    fun read(): String = synchronized(storageLock) {
        val file = record()
        try {
            val sealed = file.openRead().use { source ->
                val length = source.channel.size() - IV_BYTES - TAG_BYTES
                if (length !in MIN_LENGTH.toLong()..MAX_LENGTH.toLong()) return "unavailable"
                source.readBytes()
            }
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(
                Cipher.DECRYPT_MODE, keyStore().getKey(ALIAS, null) as SecretKey,
                GCMParameterSpec(TAG_BYTES * 8, sealed, 0, IV_BYTES)
            )
            val bytes = cipher.doFinal(sealed, IV_BYTES, sealed.size - IV_BYTES)
            try {
                bytes.toString(Charsets.US_ASCII).takeIf(::valid) ?: "unavailable"
            } finally {
                bytes.fill(0)
            }
        } catch (_: FileNotFoundException) {
            if (file.baseFile.exists()) "unavailable" else "missing"
        } catch (_: Exception) {
            "unavailable"
        }
    }

    private fun store(bytes: ByteArray) = synchronized(storageLock) {
        val key = keyStore().getKey(ALIAS, null) as? SecretKey ?: KeyGenerator
            .getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE).apply {
                init(KeyGenParameterSpec.Builder(
                    ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
                ).setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setRandomizedEncryptionRequired(true)
                    .build())
            }.generateKey()
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, key)
        check(cipher.iv.size == IV_BYTES)
        val file = record()
        val target = file.startWrite()
        try {
            target.write(cipher.iv)
            target.write(cipher.doFinal(bytes))
            file.finishWrite(target)
        } catch (error: Exception) {
            file.failWrite(target)
            throw error
        }
    }

    private fun record(): AtomicFile =
        AtomicFile(File(activity.noBackupFilesDir, "oxid-preprod-access-v1"))

    private fun keyStore(): KeyStore = KeyStore.getInstance(KEYSTORE).apply { load(null) }

    private fun valid(value: CharSequence): Boolean =
        value.length in MIN_LENGTH..MAX_LENGTH && value.startsWith("nightpreprod") &&
            value.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' }

    private companion object {
        const val KEYSTORE = "AndroidKeyStore"
        const val ALIAS = "io.medianox.oxid.preprod-access-v1"
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        const val IV_BYTES = 12
        const val TAG_BYTES = 16
        const val MIN_LENGTH = 20
        const val MAX_LENGTH = 128
        val storageLock = Any()
    }
}
