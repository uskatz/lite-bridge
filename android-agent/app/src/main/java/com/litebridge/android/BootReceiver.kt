package com.litebridge.android

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val starts = intent.action == Intent.ACTION_BOOT_COMPLETED || intent.action == Intent.ACTION_MY_PACKAGE_REPLACED
        if (!starts) return
        val prefs = Prefs(context)
        if (prefs.account == null) return
        if (intent.action == Intent.ACTION_BOOT_COMPLETED) prefs.enabled = true
        if (!prefs.enabled) return
        // After an update (not a boot) Android 14+ refuses a foreground start from here; the next
        // app or tile open starts it instead of the app crashing.
        runCatching { BridgeService.start(context) }
            .onFailure { android.util.Log.w("LiteBridge", "could not start after ${intent.action}", it) }
    }
}
