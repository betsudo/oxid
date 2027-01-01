// SPDX-License-Identifier: Apache-2.0

package io.medianox.oxid.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ScannerSessionTest {
    @Test
    fun wakingAfterSleepExpiresTheScanAndDropsCallbacksFromTheOldGeneration() {
        var elapsed = 15L
        val scanner = ScannerSession { elapsed }
        val interrupted = requireNotNull(scanner.start())
        scanner.captureHostSuspended()
        assertNull(scanner.start())

        elapsed += 20 * 60 * 1000
        scanner.expire()
        scanner.finish(interrupted, "succeeded", "late fixture")
        assertEquals(ScannerHandoff("timed_out"), scanner.take())

        val replacement = requireNotNull(scanner.start())
        assertNotEquals(interrupted, replacement)
        scanner.finish(interrupted, "cancelled")
        assertEquals(ScannerHandoff("scanning"), scanner.take())
        scanner.finish(replacement, "succeeded", "fresh fixture")
        scanner.finish(replacement, "cancelled")
        assertEquals(ScannerHandoff("succeeded", "fresh fixture"), scanner.take())
        assertEquals(ScannerHandoff("idle"), scanner.take())
    }

    @Test
    fun aNormalCameraReturnRetainsTheResultEvenIfRustPollsLater() {
        var elapsed = 0L
        val scanner = ScannerSession { elapsed }
        val owner = requireNotNull(scanner.start())
        scanner.captureHostSuspended()
        elapsed = 59_999
        scanner.expire()
        scanner.finish(owner, "succeeded", "fixture")
        elapsed += 1000
        assertEquals(ScannerHandoff("succeeded", "fixture"), scanner.timeout())
    }

    @Test
    fun aLateCallbackCannotWinTheResumeRace() {
        var elapsed = 0L
        val scanner = ScannerSession { elapsed }
        val owner = requireNotNull(scanner.start())
        scanner.captureHostSuspended()
        elapsed = 60_000
        scanner.finish(owner, "succeeded", "late fixture")
        assertEquals(ScannerHandoff("timed_out"), scanner.take())
    }
}
