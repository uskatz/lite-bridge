package com.litebridge.android

import android.app.Activity
import android.content.ClipboardManager
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.util.Log
import android.service.quicksettings.TileService
import android.widget.Toast

/** Share-sheet target "Send to computer": text goes as a clip, files and images upload through the hub. */
class ShareActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (!Prefs(this).enabled) {
            Toast.makeText(this, "Sync paused. Resume LiteBridge first.", Toast.LENGTH_SHORT).show()
            return finish()
        }
        val uris = when (intent.action) {
            Intent.ACTION_SEND -> listOfNotNull(intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java))
            Intent.ACTION_SEND_MULTIPLE -> intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
            else -> emptyList()
        }
        if (uris.isEmpty()) {
            sendToMac(this, intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString())
            return finish()
        }
        // The read grant ends with this activity, so copy before finishing.
        Thread {
            val result = runCatching { ClipFiles.prepare(this, uris) }
                .onFailure { Log.w("LiteBridge", "could not read the shared files", it) }
            runOnUiThread {
                val message = result.fold(
                    onSuccess = { prepared ->
                        if (prepared == null) "Can’t read the selected file"
                        else "Sending ${prepared.file.name}".also { BridgeService.sendFile(this, prepared) }
                    },
                    onFailure = { it.message ?: "Can’t read file" },
                )
                Toast.makeText(this, message, Toast.LENGTH_SHORT).show()
                finish()
            }
        }.start()
    }
}

/**
 * Android only lets the focused app read the clipboard, so the Quick Settings tile opens this
 * invisible activity, reads the clipboard once the window has focus, and closes.
 */
class SendClipboardActivity : Activity() {
    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus || isFinishing) return
        val clip = getSystemService(ClipboardManager::class.java).primaryClip
        val text = clip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(this)?.toString()
        sendToMac(this, text)
        finish()
    }
}

class SendClipboardTile : TileService() {
    override fun onClick() {
        openAndCollapse(Intent(this, SendClipboardActivity::class.java))
    }
}

private fun sendToMac(activity: Activity, text: String?) {
    val message = when {
        !Prefs(activity).enabled -> "Sync paused. Resume LiteBridge first."
        text.isNullOrEmpty() -> "No text to send"
        text.toByteArray().size > BridgeService.MAX_TEXT_BYTES -> "Text exceeds 256 KB"
        else -> {
            BridgeService.send(activity, BridgeService.clipText(text))
            "Sent to computer"
        }
    }
    Toast.makeText(activity, message, Toast.LENGTH_SHORT).show()
}
