// SPDX-License-Identifier: Apache-2.0

package dev.dioxus.main

import android.content.Intent
import android.os.Bundle
import android.util.Log
import java.nio.ByteBuffer
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import io.medianox.oxid.mobile.OxidMobilePlugin

typealias BuildConfig = io.medianox.oxid.BuildConfig

/**
 * Keeps Dioxus/Wry as the host while adding the smallest Android lifecycle seam
 * required for cold and warm identity app links.
 */
class MainActivity : WryActivity() {
    private val oxidMobilePlugin by lazy { OxidMobilePlugin(this) }
    private var oxidWebView: WebView? = null
    private lateinit var applicationBackCallback: OnBackPressedCallback

    override val handleBackNavigation: Boolean = false

    override fun onCreate(savedInstanceState: Bundle?) {
        oxidMobilePlugin.protectScreenBeforePause()
        captureIdentityLink(intent)
        super.onCreate(savedInstanceState)
        applicationBackCallback = object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                val webView = oxidWebView
                if (webView == null) {
                    delegateBackToHost()
                    return
                }
                webView.evaluateJavascript(APPLICATION_BACK_SCRIPT) { handled ->
                    if (handled != "true") delegateBackToHost()
                }
            }
        }
        onBackPressedDispatcher.addCallback(this, applicationBackCallback)
    }

    override fun onWebViewCreate(webView: WebView) {
        super.onWebViewCreate(webView)
        oxidWebView = webView
    }

    override fun onNewIntent(intent: Intent) {
        captureIdentityLink(intent)
        setIntent(intent)
        super.onNewIntent(intent)
    }

    override fun onResume() {
        oxidMobilePlugin.resumeScreenPrivacy()
        super.onResume()
        Log.i("OxidLifecycle", "android_resumed")
    }

    override fun onPause() {
        oxidMobilePlugin.protectScreenBeforePause()
        OxidMobilePlugin.captureScanHostSuspended()
        super.onPause()
        Log.i("OxidLifecycle", "android_paused")
    }

    @Deprecated("Android activity-result callback required by the device credential prompt")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (!OxidMobilePlugin.captureBackupDocumentResult(
                this,
                requestCode,
                resultCode,
                data
            ) && !OxidMobilePlugin.captureCustodyAuthorizationResult(requestCode, resultCode)
        ) {
            super.onActivityResult(requestCode, resultCode, data)
        }
    }

    private fun captureIdentityLink(intent: Intent?) {
        if (intent?.action != Intent.ACTION_VIEW) return
        val scheme = intent.data?.scheme ?: return
        if (scheme != "openid-credential-offer" && scheme != "openid4vp") return
        OxidMobilePlugin.captureIdentityLink(intent.dataString)
    }

    private fun delegateBackToHost() {
        applicationBackCallback.isEnabled = false
        try {
            onBackPressedDispatcher.onBackPressed()
        } finally {
            applicationBackCallback.isEnabled = true
        }
    }

    /** JNI entry points use the activity instance so Android resolves classes with the app loader. */
    fun oxidReadPreprodProjectId(): String = oxidMobilePlugin.readPreprodProjectId()

    fun oxidBeginPreprodProjectIdSetup(): String = oxidMobilePlugin.beginPreprodProjectIdSetup()

    fun oxidStartScanJson(): String = oxidMobilePlugin.startScanJson()

    fun oxidTakeScanResultJson(): String = oxidMobilePlugin.takeScanResultJson()

    fun oxidTimeoutScanJson(): String = oxidMobilePlugin.timeoutScanJson()

    fun oxidTakeIdentityLinkJson(): String = oxidMobilePlugin.takeIdentityLinkJson()

    fun oxidVirtualDeviceProfileJson(): String = oxidMobilePlugin.virtualDeviceProfileJson()

    fun oxidCopyPublicReceiveAddress(value: String): String =
        oxidMobilePlugin.copyPublicReceiveAddress(value)

    fun oxidSharePublicReceiveAddress(value: String): String =
        oxidMobilePlugin.sharePublicReceiveAddress(value)

    fun oxidSetScreenPrivacy(enabled: Boolean): String =
        oxidMobilePlugin.setScreenPrivacy(enabled)

    fun oxidStartBackupExportJson(request: String): String =
        oxidMobilePlugin.startBackupExportJson(request)

    fun oxidStartBackupImportJson(): String = oxidMobilePlugin.startBackupImportJson()

    fun oxidTakeBackupDocumentResultJson(): String =
        oxidMobilePlugin.takeBackupDocumentResultJson()

    fun oxidAuthorizeRecoveryPhraseRevealJson(): String =
        oxidMobilePlugin.authorizeRecoveryPhraseRevealJson()

    fun oxidCustodyInspectControl(profileId: String): String =
        oxidMobilePlugin.custodyInspectControl(profileId)

    fun oxidCustodyInitializeControl(profileId: String, source: ByteBuffer): String =
        oxidMobilePlugin.custodyInitializeControl(profileId, source)

    fun oxidCustodyPrepareUnlockControl(profileId: String, reason: String): String =
        oxidMobilePlugin.custodyPrepareUnlockControl(profileId, reason)

    fun oxidCustodyPrepareLoadControl(profileId: String): String =
        oxidMobilePlugin.custodyPrepareLoadControl(profileId)

    fun oxidCustodyPendingLengthJson(): String = oxidMobilePlugin.custodyPendingLengthJson()

    fun oxidCustodyTakePending(request: String, destination: ByteBuffer): String =
        oxidMobilePlugin.custodyTakePending(request, destination)

    fun oxidCustodyDiscardPending(): String = oxidMobilePlugin.custodyDiscardPending()

    fun oxidCustodySaveControl(profileId: String, source: ByteBuffer): String =
        oxidMobilePlugin.custodySaveControl(profileId, source)

    fun oxidCustodyLockControl(profileId: String): String =
        oxidMobilePlugin.custodyLockControl(profileId)

    /** Smoke-only JNI failure injection; normal builds have no Rust caller for this method. */
    fun oxidThrowForJniRecoveryTest(): String {
        if (BuildConfig.DEBUG) throw IllegalStateException()
        return "{\"status\":\"unavailable\"}"
    }

    /** Side-effect-free second call for the smoke-only JNI recovery probe. */
    fun oxidJniRecoveryProbeJson(): String = "{\"status\":\"ready\"}"

    companion object {
        private const val APPLICATION_BACK_SCRIPT = """
            (() => {
                const action = document.querySelector('button.back-action');
                if (!(action instanceof HTMLButtonElement) || action.disabled) return false;
                action.click();
                return true;
            })()
        """
    }
}
