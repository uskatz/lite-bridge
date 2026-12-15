package com.litebridge.android

import android.app.Notification
import android.content.ClipData
import android.content.ClipboardManager
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import org.json.JSONObject

/** Reads posted notifications (SMS, RCS, KakaoTalk, banking apps) and forwards verification codes. */
class OtpListener : NotificationListenerService() {
    private var lastCode: String? = null
    private var lastCodeAt = 0L

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        val prefs = Prefs(this)
        // Off means off: a code must not restart the bridge the user turned off.
        if (sbn.packageName == packageName || sbn.isOngoing || !prefs.enabled || !prefs.features.otp) return
        val notification = sbn.notification
        if (notification.flags and Notification.FLAG_GROUP_SUMMARY != 0) return
        val extras = notification.extras
        val body = extras.getCharSequence(Notification.EXTRA_BIG_TEXT) ?: extras.getCharSequence(Notification.EXTRA_TEXT)
        val text = listOfNotNull(extras.getCharSequence(Notification.EXTRA_TITLE), body).joinToString("\n")
        val code = OtpExtractor.extract(text) ?: return

        val now = System.currentTimeMillis()
        if (code == lastCode && now - lastCodeAt < DUPLICATE_WINDOW_MS) return
        lastCode = code
        lastCodeAt = now

        getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipFiles.tagged(ClipData.newPlainText("Verification code", code), sensitive = true))
        BridgeService.send(
            this,
            JSONObject().put("type", "OTP_DETECTED").put("code", code).put("sourceApp", sbn.packageName).put("ts", now),
        )
    }

    companion object {
        private const val DUPLICATE_WINDOW_MS = 10_000L
    }
}
