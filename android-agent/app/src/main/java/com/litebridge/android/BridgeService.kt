package com.litebridge.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.BroadcastReceiver
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.net.wifi.WifiManager
import android.os.IBinder
import android.os.PowerManager
import android.os.ParcelFileDescriptor
import android.util.Log
import okhttp3.OkHttpClient
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.Executors
import java.util.UUID

/** Foreground service that owns the hub connection for the whole app. */
class BridgeService : Service() {
    private var link: HubLink? = null
    private var files: HubFiles? = null
    private var client: OkHttpClient? = null
    private var lastNetwork: Network? = null
    private val io = Executors.newSingleThreadExecutor()
    private val prefs by lazy { Prefs(this) }
    private var shizukuClipboard: ShizukuClipboard? = null
    private val networkCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            mainExecutor.execute {
                val changed = lastNetwork != null && lastNetwork != network
                lastNetwork = network
                if (changed) link?.reconnectNow()
            }
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private val power by lazy { getSystemService(PowerManager::class.java) }

    /** One timed lock for the screen-off grace period and for frames sent while paused. */
    private val linkWake by lazy {
        power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "LiteBridge:link").apply { setReferenceCounted(false) }
    }

    private val screenTimer = android.os.Handler(android.os.Looper.getMainLooper())
    private val pauseLink = Runnable {
        if (controller == null && !power.isInteractive) link?.pause()
    }

    private val screenReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            when (intent.action) {
                Intent.ACTION_SCREEN_OFF -> schedulePause()
                Intent.ACTION_SCREEN_ON, Intent.ACTION_USER_PRESENT -> wake()
            }
        }
    }

    /** Screen off: close the socket after a short grace period, unless another device is controlling this phone. */
    private fun schedulePause() {
        screenTimer.removeCallbacks(pauseLink)
        if (controller != null || link == null) return
        // Handler timers stop in deep sleep; hold the CPU just long enough for the close to run.
        linkWake.acquire(PAUSE_GRACE_MS + 5_000)
        screenTimer.postDelayed(pauseLink, PAUSE_GRACE_MS)
    }

    private fun wake() {
        // An activity can resume under a dark screen, e.g. after a share from another app finishes.
        if (!power.isInteractive) return
        screenTimer.removeCallbacks(pauseLink)
        link?.resume()
    }

    override fun onCreate() {
        super.onCreate()
        instance = this
        starting = false
        BridgeTile.refresh(this)
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel(CHANNEL_STATUS, "Connection status", NotificationManager.IMPORTANCE_MIN))
        manager.createNotificationChannel(NotificationChannel(CHANNEL_FILES, "Files", NotificationManager.IMPORTANCE_DEFAULT))
        manager.createNotificationChannel(NotificationChannel(CHANNEL_RECEIVED, "Clipboard received", NotificationManager.IMPORTANCE_DEFAULT))
        manager.createNotificationChannel(NotificationChannel(CHANNEL_SETUP, "Setup required", NotificationManager.IMPORTANCE_HIGH))
        manager.createNotificationChannel(NotificationChannel(CHANNEL_UPDATES, "Updates", NotificationManager.IMPORTANCE_DEFAULT))
        startForeground(NOTIFICATION_ID, statusNotification("Connecting to hub…"), ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(networkCallback)
        registerReceiver(screenReceiver, IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_USER_PRESENT)
        })
        shizukuClipboard = ShizukuClipboard(this, ::onCopied, ::onCopiedImage, ::onShizukuState).also { it.start() }
        checkForUpdate.run()
    }

    private val updateTimer = android.os.Handler(android.os.Looper.getMainLooper())

    /** Looks for a release every 12 hours and announces each new version once. */
    private val checkForUpdate: Runnable = object : Runnable {
        override fun run() {
            Updates.refresh(this@BridgeService, quietly = true) { update ->
                val seen = getSharedPreferences("updates", MODE_PRIVATE)
                if (seen.getString("announced", null) == update.version) return@refresh
                seen.edit().putString("announced", update.version).apply()
                val open = PendingIntent.getActivity(
                    this@BridgeService, 0, Intent(this@BridgeService, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
                )
                val notification = Notification.Builder(this@BridgeService, CHANNEL_UPDATES)
                    .setSmallIcon(R.drawable.ic_stat)
                    .setContentTitle("LiteBridge ${update.version} update")
                    .setContentText("Tap to install")
                    .setContentIntent(open)
                    .setAutoCancel(true)
                    .build()
                getSystemService(NotificationManager::class.java).notify(UPDATE_ID, notification)
            }
            updateTimer.postDelayed(this, UPDATE_INTERVAL_MS)
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (!prefs.enabled) {
            stopSelf()
            return START_NOT_STICKY
        }
        if (link == null || intent?.action == ACTION_RELOAD) restartLink()
        intent?.getStringExtra(EXTRA_FRAME)?.let { link?.send(JSONObject(it)) }
        intent?.getStringExtra(EXTRA_FILE)?.let { sendFile(File(it), intent.getStringExtra(EXTRA_MIME) ?: ClipFiles.mimeFor(it)) }
        return START_STICKY
    }

    override fun onDestroy() {
        getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(networkCallback)
        unregisterReceiver(screenReceiver)
        screenTimer.removeCallbacks(pauseLink)
        if (linkWake.isHeld) linkWake.release()
        shizukuClipboard?.stop()
        shizukuClipboard = null
        closeLink()
        io.shutdownNow()
        updateTimer.removeCallbacks(checkForUpdate)
        instance = null
        // The app and the tile show "running" from the instance, so tell them it is gone.
        statusListener?.invoke(status)
        BridgeTile.refresh(this)
        super.onDestroy()
    }

    private fun restartLink() {
        closeLink()
        val account = prefs.account ?: return publish(Status("Connect to a hub", Status.Tone.PROBLEM, short = "Hub required"))
        val client = HubTls.client(account).also { client = it }
        files = HubFiles(account, client)
        // Started with the screen off (boot, or Android restarting the service): stay paused until it turns on.
        link = HubLink(account, client, ::onState, ::onFrame, ::onInput, linkWake, prefs).also { it.start(paused = !power.isInteractive) }
    }

    private fun closeLink() {
        endControl()
        link?.stop()
        link = null
        files?.cancelTransfers()
        files = null
        client?.dispatcher?.executorService?.shutdown()
        client = null
        publishDevices(emptyList())
    }

    private fun onState(state: HubLink.State) = publish(
        when (state) {
            HubLink.State.Connecting -> Status("Connecting to hub…", Status.Tone.PENDING, short = "Connecting…")
            is HubLink.State.Connected ->
                if (state.peers.isEmpty()) Status("Connected to hub · Waiting for devices", Status.Tone.PENDING, short = "Waiting for devices")
                else Status("Connected: ${state.peers.joinToString()}", Status.Tone.OK, short = "Connected")
            is HubLink.State.Waiting -> Status("Waiting to reconnect: ${state.reason}", Status.Tone.PROBLEM, short = "Waiting to reconnect")
            is HubLink.State.Stopped -> Status(state.reason, Status.Tone.PROBLEM, stopped = true, short = "Action required")
            HubLink.State.Paused -> Status("Screen off · Reconnecting when screen wakes", Status.Tone.OK, short = "Power saving")
        },
    ).also {
        if (state !is HubLink.State.Connected) {
            publishDevices(emptyList())
            endControl()
        }
    }

    private fun onFrame(frame: JSONObject) {
        if (!prefs.enabled) return
        val features = prefs.features
        when (frame.optString("type")) {
            "HELLO" -> publishDevices(Device.list(frame.optJSONArray("devices")))
            "DEVICE_JOINED" -> frame.optJSONObject("device")?.let {
                notifyReceived("New device connected", "${it.optString("label")} joined the hub. Remove it in LiteBridge if you don’t recognize it.")
            }
            "CLIP_TEXT" -> {
                val text = frame.optString("text")
                if (!features.text || text.isEmpty() || text.toByteArray().size > MAX_TEXT_BYTES) return
                setClip(ClipData.newPlainText("LiteBridge", text))
                notifyReceived("Text copied from ${labelOf(frame)}", "Clipboard updated")
            }
            "CLIP_FILE_OFFER" -> if (features.files) FileOffer.parse(frame)?.let(::receiveFile)
            "CONTROL_MODE" -> if (frame.optBoolean("active")) startControl(labelOf(frame), frame.optJSONObject("udp")) else endControl()
        }
    }

    private fun labelOf(frame: JSONObject): String {
        val id = frame.optString("from")
        return devices.firstOrNull { it.id == id }?.label ?: id.ifEmpty { "Another device" }
    }

    /** Another device's keyboard and mouse drive this phone through the Shizuku watcher's virtual device. */
    private fun onInput(packet: ByteArray) {
        if (packet.firstOrNull()?.toInt() == UhidInput.PROBE) {
            link?.sendBinary(packet)
            link?.sendBinary(arrivals.report())
            return
        }
        if (packet.firstOrNull()?.toInt() == UhidInput.MOUSE_MOVE || packet.firstOrNull()?.toInt() == UhidInput.MOUSE_TOTAL) arrivals.moved()
        if (shizukuClipboard?.input(packet) == false) mainExecutor.execute { controlUnavailable() }
    }

    private var controller: String? = null
    private val arrivals = Arrivals()
    private var udpMoves: UdpMoves? = null

    /** Keeps Wi-Fi out of power save while controlled; otherwise the router holds packets for the phone for up to ~100 ms. */
    private val lowLatency by lazy {
        getSystemService(WifiManager::class.java).createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "LiteBridge:control")
            .apply { setReferenceCounted(false) }
    }

    private fun startControl(label: String, udp: JSONObject?) {
        controller = label
        arrivals.reset()
        lowLatency.acquire()
        udpMoves?.close()
        udpMoves = udp?.let { offer ->
            val account = prefs.account ?: return@let null
            runCatching { UdpMoves(account.base, offer.getInt("port"), offer.getString("token"), ::onInput) }.getOrNull()
        }
        val notification = Notification.Builder(this, CHANNEL_STATUS)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle("Controlled by ${label}")
            .setContentText("Your computer’s keyboard and mouse are controlling this phone")
            .setOngoing(true)
            .build()
        getSystemService(NotificationManager::class.java).notify(CONTROL_ID, notification)
    }

    private fun endControl() {
        if (controller == null) return
        controller = null
        lowLatency.release()
        udpMoves?.close()
        udpMoves = null
        shizukuClipboard?.endInput()
        getSystemService(NotificationManager::class.java).cancel(CONTROL_ID)
        // The screen went off while controlled; pause now that nothing needs the socket.
        if (!power.isInteractive) schedulePause()
    }

    private var warnedNoShizuku = false

    private fun controlUnavailable() {
        if (warnedNoShizuku) return
        warnedNoShizuku = true
        notifyReceived("Keyboard and mouse control unavailable", "Start Shizuku to control this phone from another device.")
    }

    /** The user copied text in another app. Clips this app wrote never reach here. */
    private fun onCopied(text: String) {
        if (!prefs.enabled || !prefs.features.text || text.toByteArray().size > MAX_TEXT_BYTES) return
        link?.send(clipText(text))
    }

    /** An image copied in another app, streamed from the watcher. Copied into the clip cache, then offered. */
    private fun onCopiedImage(image: ParcelFileDescriptor, mimeType: String) {
        val input = ParcelFileDescriptor.AutoCloseInputStream(image)
        if (!prefs.enabled || !prefs.features.files) return input.close()
        io.execute {
            val slot = ClipFiles.newSlot(this, UUID.randomUUID().toString())
            val stamp = java.text.SimpleDateFormat("yyyyMMdd-HHmmss", java.util.Locale.ROOT).format(java.util.Date())
            val extension = android.webkit.MimeTypeMap.getSingleton().getExtensionFromMimeType(mimeType) ?: "png"
            val target = File(slot, "Image-$stamp.$extension")
            val size = runCatching { input.use { ClipFiles.copyCapped(it, target) } }.getOrDefault(0L)
            when {
                size == 0L -> slot.deleteRecursively()
                size > ClipFiles.MAX_BYTES -> {
                    slot.deleteRecursively()
                    mainExecutor.execute { notifyFile("Couldn’t send image", "Exceeds 50 MB", null) }
                }
                else -> sendFile(target, mimeType)
            }
        }
    }

    private fun setClip(clip: ClipData) {
        runCatching { getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipFiles.tagged(clip)) }
            .onFailure { Log.w("LiteBridge", "could not set the clipboard", it) }
    }

    /** Images go to the clipboard. Other files land in Download/LiteBridge with a notification to open them. */
    private fun receiveFile(offer: FileOffer) {
        val files = files ?: return
        val sender = devices.firstOrNull { it.id == offer.from }?.label ?: offer.from.ifEmpty { "Another device" }
        io.execute { receiveFile(offer, files, sender) }
    }

    private fun receiveFile(offer: FileOffer, files: HubFiles, sender: String) {
        val result = runCatching {
            ClipFiles.prune(this)
            val target = File(ClipFiles.newSlot(this, offer.id), offer.safeFilename)
            files.download(offer, target)
            target
        }
        mainExecutor.execute {
            if (!prefs.enabled || this.files !== files) return@execute
            result.onFailure { return@execute notifyFile("Couldn’t receive file", it.message ?: "Unknown error", null) }
            val file = result.getOrThrow()
            if (offer.isImage) {
                setClip(ClipData.newUri(contentResolver, file.name, ClipFileProvider.uriFor(this, file)))
                notifyReceived("Image copied from ${sender}", file.name)
                return@execute
            }
            val saved = runCatching { ClipFiles.saveToDownloads(this, file, offer.mimeType) }.getOrNull()
            if (saved == null) return@execute notifyFile("Couldn’t save file", file.name, null)
            val open = Intent(Intent.ACTION_VIEW).setDataAndType(saved, offer.mimeType)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
            notifyFile("File received from ${sender}", "${file.name} · Downloads/LiteBridge", Intent.createChooser(open, file.name).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
    }

    private fun sendFile(file: File, mimeType: String) {
        val files = files ?: return notifyFile("Couldn’t send file", "Not connected to hub", null)
        if (!prefs.enabled || !prefs.features.files) return
        io.execute { sendFile(file, mimeType, files) }
    }

    private fun sendFile(file: File, mimeType: String, files: HubFiles) {
        val id = file.parentFile?.name?.takeIf { runCatching { UUID.fromString(it) }.isSuccess } ?: UUID.randomUUID().toString()
        val result = runCatching {
            val hash = ClipFiles.sha256(file)
            files.upload(id, file, mimeType)
            JSONObject()
                .put("type", "CLIP_FILE_OFFER")
                .put("id", id)
                .put("sha256", hash)
                .put("filename", file.name)
                .put("mimeType", mimeType)
                .put("size", file.length())
                .put("ts", System.currentTimeMillis())
        }
        mainExecutor.execute {
            if (!prefs.enabled || this.files !== files) return@execute
            result.onSuccess { link?.send(it) }
                .onFailure { notifyFile("Couldn’t send file", it.message ?: "Unknown error", null) }
        }
    }

    /** One replaceable notification for what arrived, so a run of copies does not pile up. */
    private fun notifyReceived(title: String, text: String) {
        if (!prefs.features.notifications) return
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val notification = Notification.Builder(this, CHANNEL_RECEIVED)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle(title)
            .setContentText(text)
            .setContentIntent(open)
            .setAutoCancel(true)
            .setTimeoutAfter(60_000)
            .build()
        getSystemService(NotificationManager::class.java).notify(RECEIVED_ID, notification)
    }

    /** After a reboot Shizuku waits to be started again by hand; say so once it had been in use. */
    private fun onShizukuState(state: ShizukuClipboard.State) {
        val manager = getSystemService(NotificationManager::class.java)
        if (state == ShizukuClipboard.State.WATCHING) {
            prefs.shizukuUsed = true
            manager.cancel(SHIZUKU_ID)
            return
        }
        if (state != ShizukuClipboard.State.NOT_RUNNING || !prefs.shizukuUsed) return
        val launch = packageManager.getLaunchIntentForPackage(ShizukuClipboard.PACKAGE) ?: return
        val notification = Notification.Builder(this, CHANNEL_SETUP)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle("Restart Shizuku")
            .setContentText("Shizuku stops after a restart. Start it again to send copied items automatically.")
            .setContentIntent(PendingIntent.getActivity(this, 1, launch, PendingIntent.FLAG_IMMUTABLE))
            .setAutoCancel(true)
            .build()
        manager.notify(SHIZUKU_ID, notification)
    }

    private fun publishDevices(list: List<Device>) {
        devices = list
        devicesListener?.invoke(list)
    }

    private fun notifyFile(title: String, text: String, open: Intent?) {
        val builder = Notification.Builder(this, CHANNEL_FILES)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle(title)
            .setContentText(text)
            .setAutoCancel(true)
        open?.let { builder.setContentIntent(PendingIntent.getActivity(this, nextFileNotification, it, PendingIntent.FLAG_IMMUTABLE)) }
        getSystemService(NotificationManager::class.java).notify(nextFileNotification++, builder.build())
    }

    private fun publish(status: Status) {
        Companion.status = status
        statusListener?.invoke(status)
        BridgeTile.refresh(this)
        getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, statusNotification(status.text))
    }

    private fun statusNotification(text: String): Notification {
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        return Notification.Builder(this, CHANNEL_STATUS)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle("LiteBridge")
            .setContentText(text)
            .setContentIntent(open)
            .setOngoing(true)
            .build()
    }

    companion object {
        private const val CHANNEL_STATUS = "status"
        private const val CHANNEL_FILES = "files"
        private const val CHANNEL_RECEIVED = "received"
        private const val CHANNEL_SETUP = "setup"
        private const val CHANNEL_UPDATES = "updates"
        private const val UPDATE_ID = 5
        private const val UPDATE_INTERVAL_MS = 12 * 60 * 60 * 1000L
        private const val RECEIVED_ID = 2
        private const val SHIZUKU_ID = 3
        private const val CONTROL_ID = 4
        private const val EXTRA_FILE = "file"
        private const val EXTRA_MIME = "mime"
        private var nextFileNotification = 100
        private const val NOTIFICATION_ID = 1
        private const val ACTION_RELOAD = "com.litebridge.android.RELOAD"
        private const val PAUSE_GRACE_MS = 15_000L
        private const val EXTRA_FRAME = "frame"
        const val MAX_TEXT_BYTES = 256 * 1024

        private var instance: BridgeService? = null
        val running get() = instance != null

        /** Set between turnOn and the service's onCreate, so the tile does not flicker off. */
        var starting = false
            private set
        var status = Status.STOPPED
            private set
        var statusListener: ((Status) -> Unit)? = null

        /** Every device on the hub, this phone included, from the latest HELLO. */
        var devices: List<Device> = emptyList()
            private set
        var devicesListener: ((List<Device>) -> Unit)? = null

        fun start(context: Context, reload: Boolean = false) {
            val intent = Intent(context, BridgeService::class.java)
            if (reload) intent.action = ACTION_RELOAD
            context.startForegroundService(intent)
        }

        /** Turns LiteBridge on from the tile or the app. False when Android refused the start. */
        fun turnOn(context: Context): Boolean {
            Prefs(context).enabled = true
            return runCatching { start(context) }
                .onSuccess { starting = true }
                .onFailure { Log.w("LiteBridge", "could not start the bridge service", it) }
                .isSuccess
        }

        /** Turns LiteBridge off until the user turns it on again. */
        fun turnOff(context: Context) {
            Prefs(context).apply { enabled = false; discardPending = true }
            starting = false
            instance?.closeLink()
            stop(context)
            BridgeTile.refresh(context)
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, BridgeService::class.java))
            status = Status.STOPPED
            statusListener?.invoke(status)
        }

        /** Sends a frame now if the service runs, otherwise starts it and hands the frame over. */
        fun send(context: Context, frame: JSONObject) {
            if (!Prefs(context).enabled) return
            instance?.link?.let { return it.send(frame) }
            runCatching {
                context.startForegroundService(Intent(context, BridgeService::class.java).putExtra(EXTRA_FRAME, frame.toString()))
            }.onFailure { Log.w("LiteBridge", "could not start the bridge service from the background", it) }
        }

        /** Uploads a file already copied into the clip cache and offers it to the other devices. */
        fun sendFile(context: Context, prepared: ClipFiles.Prepared) {
            if (!Prefs(context).enabled) return
            val intent = Intent(context, BridgeService::class.java)
                .putExtra(EXTRA_FILE, prepared.file.path)
                .putExtra(EXTRA_MIME, prepared.mimeType)
            runCatching { context.startForegroundService(intent) }
                .onFailure { Log.w("LiteBridge", "could not start the bridge service from the background", it) }
        }

        /** The app came to the front: reconnect now if the link was paused or waiting out a backoff. */
        fun wake() = instance?.wake()

        fun refreshShizuku() = instance?.shizukuClipboard?.refresh()

        /** Null when Shizuku is not watching; otherwise "" on success or what failed. */
        fun grantNotificationAccess(listener: String) = instance?.shizukuClipboard?.grantNotificationAccess(listener)

        /** Sends a management frame (rename, remove) when connected. */
        fun sendNow(frame: JSONObject) = instance?.link?.send(frame)

        fun clipText(text: String): JSONObject = JSONObject()
            .put("type", "CLIP_TEXT")
            .put("id", UUID.randomUUID().toString())
            .put("sha256", sha256(text))
            .put("text", text)
            .put("ts", System.currentTimeMillis())

        private fun sha256(text: String) =
            MessageDigest.getInstance("SHA-256").digest(text.toByteArray()).joinToString("") { "%02x".format(it) }
    }
}

data class Device(val id: String, val label: String, val platform: String, val online: Boolean) {
    companion object {
        fun list(array: org.json.JSONArray?): List<Device> = (0 until (array?.length() ?: 0)).map {
            val item = array!!.getJSONObject(it)
            Device(item.optString("id"), item.optString("label"), item.optString("platform"), item.optBoolean("online"))
        }
    }
}

/** [stopped] means the link gave up for good (removed, outdated, wrong certificate) and needs the user. */
/** [short] fits the quick settings tile's one-line subtitle. */
data class Status(val text: String, val tone: Tone, val stopped: Boolean = false, val short: String = text) {
    enum class Tone { OK, PENDING, PROBLEM, OFF }

    companion object {
        val STOPPED = Status("Stopped", Tone.OFF, short = "Off")
    }
}
