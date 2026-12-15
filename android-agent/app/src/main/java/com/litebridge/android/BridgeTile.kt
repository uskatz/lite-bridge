package com.litebridge.android

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService

/** Opens [intent] and closes the quick settings panel; Android 14 takes only a PendingIntent. */
@SuppressLint("StartActivityAndCollapseDeprecated")
fun TileService.openAndCollapse(intent: Intent) {
    intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    if (Build.VERSION.SDK_INT >= 34) {
        startActivityAndCollapse(PendingIntent.getActivity(this, 0, intent, PendingIntent.FLAG_IMMUTABLE))
    } else {
        @Suppress("DEPRECATION")
        startActivityAndCollapse(intent)
    }
}

/** Quick settings tile that turns LiteBridge on and off, like the system's own toggles. */
class BridgeTile : TileService() {
    override fun onStartListening() {
        live = this
        render()
    }

    override fun onStopListening() {
        if (live === this) live = null
    }

    override fun onClick() {
        when {
            Prefs(this).account == null -> return openApp()
            isOn() -> BridgeService.turnOff(this)
            // Android can refuse a foreground service start from here; the app starts it instead.
            !BridgeService.turnOn(this) -> return openApp()
        }
        render()
    }

    /** The service starts a moment after the click, so a start in flight already counts as on. */
    private fun isOn() = BridgeService.running || BridgeService.starting

    private fun render() {
        val tile = qsTile ?: return
        val linked = Prefs(this).account != null
        val on = linked && isOn()
        tile.state = if (on) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        tile.label = "LiteBridge"
        tile.subtitle = when {
            !linked -> "Hub required"
            !on -> "Off"
            !BridgeService.running -> "Starting…"
            else -> BridgeService.status.short
        }
        tile.updateTile()
    }

    private fun openApp() = openAndCollapse(Intent(this, MainActivity::class.java))

    companion object {
        /** Asks the system to redraw the tile after LiteBridge turns on, off or changes state. */
        fun refresh(context: Context) {
            live?.let { tile -> android.os.Handler(android.os.Looper.getMainLooper()).post { tile.render() } }
            TileService.requestListeningState(context, ComponentName(context, BridgeTile::class.java))
        }

        /** The tile while the quick settings panel shows it. */
        private var live: BridgeTile? = null
    }
}
