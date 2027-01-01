// SPDX-License-Identifier: Apache-2.0

package io.medianox.oxid.mobile

internal data class ScannerHandoff(val status: String, val payload: String? = null)

/** The native one-item handoff. ScannerState serializes all access to it. */
internal class ScannerSession(private val elapsedRealtime: () -> Long) {
    private var handoff = ScannerHandoff("idle")
    private var generation = 0L
    private var startedAt = 0L
    var hostSuspended = false
        private set

    fun start(): Long? {
        if (handoff.status == "scanning") return null
        generation += 1
        startedAt = elapsedRealtime()
        settle(ScannerHandoff("scanning"))
        return generation
    }

    fun captureHostSuspended() {
        if (handoff.status == "scanning") hostSuspended = true
    }

    fun expire() {
        // Android elapsed realtime includes deep sleep. Match the Rust port's
        // 60-second budget even when its monotonic timer is paused by sleep.
        if (handoff.status == "scanning" && elapsedRealtime() - startedAt >= 60_000L) {
            settle(ScannerHandoff("timed_out"))
        }
    }

    fun finish(owner: Long, status: String, payload: String? = null) {
        expire()
        if (owner == generation && handoff.status == "scanning") {
            settle(ScannerHandoff(status, payload))
        }
    }

    fun take(): ScannerHandoff {
        expire()
        val current = handoff
        if (current.status != "scanning") settle(ScannerHandoff("idle"))
        return current
    }

    fun timeout(): ScannerHandoff {
        if (handoff.status == "scanning") settle(ScannerHandoff("timed_out"))
        return take()
    }

    private fun settle(result: ScannerHandoff) {
        handoff = result
        hostSuspended = false
    }
}
