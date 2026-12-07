// SPDX-License-Identifier: Apache-2.0
package io.medianox.oxid.mobile

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class CustodyVaultFilesTest {
    @get:Rule val folder = TemporaryFolder()

    private fun record(slot: VaultSlot) = File(folder.root, "vault-${slot.revision}.json")

    @Test
    fun interruptedCurrentSaveKeepsItsSlotAndPreventsRemigration() {
        val legacy = record(VaultSlot.LEGACY).apply { writeText("old") }
        val current = record(VaultSlot.CURRENT)
        val backup = File(current.path + ".bak").apply { writeText("newer") }

        assertEquals(VaultSlot.CURRENT, VaultSlot.recoverable(::record))
        assertFalse(publishNewVaultRecord(current, legacy.readBytes()) {
            fail("a recoverable current record must not be overwritten")
            false
        })
        assertEquals("newer", backup.readText())
        assertFalse(current.exists())
    }

    @Test
    fun rejectedReadbackAndFailedRenameLeaveLegacyActive() {
        val legacy = record(VaultSlot.LEGACY).apply { writeText("original") }
        val current = record(VaultSlot.CURRENT)
        assertFalse(publishNewVaultRecord(current, legacy.readBytes()) { false })
        assertFalse(current.exists())
        assertEquals(VaultSlot.LEGACY, VaultSlot.recoverable(::record))

        // A nonempty directory at the destination makes the final rename fail.
        assertTrue(current.mkdir())
        File(current, "blocker").writeText("fixture")
        assertFalse(publishNewVaultRecord(current, legacy.readBytes()) {
            it.readText() == "original"
        })
        assertEquals(VaultSlot.LEGACY, VaultSlot.recoverable(::record))
        assertEquals("original", legacy.readText())
        assertFalse(File(current.path + ".pending").exists())
    }

    @Test
    fun successfulPublicationMakesAuthenticatedRecordSelectable() {
        val legacy = record(VaultSlot.LEGACY).apply { writeText("original") }
        val current = record(VaultSlot.CURRENT)

        assertTrue(publishNewVaultRecord(current, legacy.readBytes()) { staged ->
            assertEquals(VaultSlot.LEGACY, VaultSlot.recoverable(::record))
            staged.readText() == "original"
        })
        assertEquals(VaultSlot.CURRENT, VaultSlot.recoverable(::record))
        assertEquals(legacy.readText(), current.readText())
    }
}
