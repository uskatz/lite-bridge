package com.litebridge.android

import android.content.ComponentName
import android.content.Context
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.util.Log
import rikka.shizuku.Shizuku

/**
 * Sends what the user copies on the phone without opening LiteBridge. Android lets only the focused
 * app or the IME read the clipboard, so a Shizuku user service watches it as the shell user.
 */
class ShizukuClipboard(
    private val context: Context,
    private val onCopied: (String) -> Unit,
    private val onCopiedImage: (ParcelFileDescriptor, String) -> Unit,
    private val onState: (State) -> Unit,
) {
    enum class State(val detail: String) {
        NOT_INSTALLED("Install Shizuku to send copied items automatically"),
        NOT_RUNNING("Start the service in Shizuku"),
        NO_PERMISSION("Grant Shizuku permission"),
        STARTING("Starting clipboard monitor"),
        WATCHING("Copied text and images are sent automatically"),
        FAILED("Couldn’t start clipboard monitor"),
    }

    private val main = Handler(Looper.getMainLooper())
    private var watcher: IClipWatcher? = null
    private var bound = false

    private val args = Shizuku.UserServiceArgs(ComponentName(context, ClipWatcherService::class.java))
        .daemon(false)
        .processNameSuffix("clip")
        // A new APK must replace a watcher still running old code.
        .version(context.packageManager.getPackageInfo(context.packageName, 0).lastUpdateTime.toInt())

    private val callback = object : IClipCallback.Stub() {
        override fun onText(text: String) {
            main.post { onCopied(text) }
        }

        /** Runs on a binder thread; the receiver owns and closes [image]. */
        override fun onImage(image: ParcelFileDescriptor, mimeType: String) = onCopiedImage(image, mimeType)

        override fun onError(message: String) {
            main.post { publish(State.FAILED, message) }
        }
    }

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            val watcher = IClipWatcher.Stub.asInterface(binder)
            runCatching { watcher.watch(callback) }
                .onSuccess { this@ShizukuClipboard.watcher = watcher; publish(State.WATCHING) }
                .onFailure { publish(State.FAILED, it.message); Log.w("LiteBridge", "clipboard watcher failed", it) }
        }

        override fun onServiceDisconnected(name: ComponentName) {
            watcher = null
            publish(currentState())
        }
    }

    private val binderReceived = Shizuku.OnBinderReceivedListener { refresh() }
    private val binderDead = Shizuku.OnBinderDeadListener { watcher = null; bound = false; publish(State.NOT_RUNNING) }
    private val permissionResult = Shizuku.OnRequestPermissionResultListener { _, _ -> refresh() }

    fun start() {
        Shizuku.addBinderReceivedListenerSticky(binderReceived, main)
        Shizuku.addBinderDeadListener(binderDead, main)
        Shizuku.addRequestPermissionResultListener(permissionResult, main)
        refresh()
    }

    fun stop() {
        Shizuku.removeBinderReceivedListener(binderReceived)
        Shizuku.removeBinderDeadListener(binderDead)
        Shizuku.removeRequestPermissionResultListener(permissionResult)
        if (bound) runCatching { Shizuku.unbindUserService(args, connection, true) }
        bound = false
        watcher = null
        publish(State.NOT_RUNNING)
    }

    /** Null when the watcher is not running; otherwise "" on success or what failed. */
    fun grantNotificationAccess(listener: String): String? =
        watcher?.let { runCatching { it.grantNotificationAccess(context.packageName, listener) }.getOrElse { e -> e.message ?: "Failed" } }

    /** False when Shizuku is not watching, so there is nothing to type into the phone with. */
    fun input(packet: ByteArray): Boolean = watcher?.let { runCatching { it.input(packet) }.isSuccess } ?: false

    fun endInput() {
        watcher?.let { runCatching { it.endInput() } }
    }

    /** Binds once Shizuku runs and the user granted it; safe to call again at any time. */
    fun refresh() {
        val state = currentState()
        if (state == State.STARTING && !bound) {
            bound = true
            runCatching { Shizuku.bindUserService(args, connection) }
                .onFailure { bound = false; publish(State.FAILED, it.message); return }
        }
        if (watcher == null) publish(state)
    }

    private fun currentState(): State = when {
        !installed(context) -> State.NOT_INSTALLED
        !Shizuku.pingBinder() -> State.NOT_RUNNING
        Shizuku.isPreV11() || Shizuku.checkSelfPermission() != PackageManager.PERMISSION_GRANTED -> State.NO_PERMISSION
        watcher != null -> State.WATCHING
        else -> State.STARTING
    }

    private fun publish(state: State, reason: String? = null) {
        Companion.state = state
        Companion.reason = reason
        onState(state)
        stateListener?.invoke()
    }

    companion object {
        const val PACKAGE = "moe.shizuku.privileged.api"
        var state = State.NOT_RUNNING
            private set
        var reason: String? = null
            private set
        var stateListener: (() -> Unit)? = null

        fun installed(context: Context) =
            runCatching { context.packageManager.getPackageInfo(PACKAGE, 0) }.isSuccess

        /** Shows Shizuku's own permission dialog; the result arrives through the running watcher. */
        fun requestPermission() {
            if (Shizuku.pingBinder()) Shizuku.requestPermission(0)
        }
    }
}
