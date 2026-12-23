// SPDX-License-Identifier: Apache-2.0
package io.medianox.oxid.mobile

import java.io.File
import java.io.FileOutputStream

internal enum class VaultSlot(val revision: Int, val authorizationSeconds: Int) {
    CURRENT(2, 30 * 60),
    LEGACY(1, 30);

    companion object {
        fun recoverable(record: (VaultSlot) -> File): VaultSlot? =
            entries.firstOrNull { hasRecoverableVaultRecord(record(it)) }
    }
}

internal fun hasRecoverableVaultRecord(file: File): Boolean =
    file.isFile || File(file.path + ".bak").isFile

/**
 * Publish a new slot only after its complete record is synced and authenticated.
 * Legacy AtomicFile implementations write directly to the base file on first
 * creation. Stage in the same directory so an interrupted first write leaves
 * the previously authorized slot selectable.
 */
internal fun publishNewVaultRecord(
    file: File,
    data: ByteArray,
    authenticate: (File) -> Boolean,
): Boolean {
    if (hasRecoverableVaultRecord(file)) return false
    val directory = file.parentFile ?: return false
    if (!directory.isDirectory && !directory.mkdirs()) return false
    val staged = File(directory, file.name + ".pending")
    return try {
        FileOutputStream(staged).use { output ->
            output.write(data)
            output.fd.sync()
        }
        authenticate(staged) && staged.renameTo(file)
    } catch (_: java.io.IOException) {
        false
    } finally {
        staged.delete()
    }
}
