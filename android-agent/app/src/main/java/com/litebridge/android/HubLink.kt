package com.litebridge.android

import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import org.json.JSONObject
import java.util.concurrent.TimeUnit

/**
 * One WebSocket to the hub. Reconnects with 1, 2, 4, 8, 15 s backoff. Frames sent while
 * disconnected wait in a small outbox and are dropped after [OUTBOX_TTL_MS], so a stale OTP
 * never reaches the Mac minutes later. All state is touched on the main thread only.
 * Stops for good when retrying cannot help: the device was removed, the hub runs another
 * protocol version, or the hub's certificate is not the one pinned at enrollment.
 *
 * While the screen is off the link is paused: no socket, so the radio stays asleep. A frame sent
 * while paused opens a short socket that delivers the outbox and closes again. Resuming connects
 * at once and asks the hub for the clipboard this device missed.
 */
class HubLink(
    private val account: HubAccount,
    private val client: OkHttpClient,
    private val onState: (State) -> Unit,
    private val onFrame: (JSONObject) -> Unit,
    /** Binary input packets. Called on OkHttp's reader thread, not the main thread, to keep input latency low. */
    private val onBinary: (ByteArray) -> Unit = {},
    /** Keeps the CPU up while a paused link delivers a frame; Handler and OkHttp timers stop in deep sleep. */
    private val wakeLock: PowerManager.WakeLock? = null,
    private val prefs: Prefs,
) {
    sealed interface State {
        data object Connecting : State
        data class Connected(val peers: List<String>) : State
        data class Waiting(val reason: String) : State
        data class Stopped(val reason: String) : State
        /** Screen off: no socket by choice, not a problem. */
        data object Paused : State
    }

    private val main = Handler(Looper.getMainLooper())
    private var socket: WebSocket? = null
    private var connected = false
    private var stopped = false
    private var paused = false
    /** Ping every 270 s once the hub says it waits long enough; an older hub drops a socket silent for 150 s. */
    private var longKeepalive = false
    private var backoffMs = 1_000L
    private val outbox = ArrayDeque<Pair<Long, String>>()
    private val retry = Runnable { connect() }

    fun start(paused: Boolean = false) {
        this.paused = paused
        if (paused) onState(State.Paused) else connect()
    }

    /** Closes the socket until [resume]. Frames still go out, each over a short socket. */
    fun pause() {
        if (stopped || paused) return
        paused = true
        main.removeCallbacks(retry)
        val open = socket
        socket = null
        connected = false
        // close(), not cancel(): cancel() drops frames that send() only queued.
        open?.close(1000, "screen off")
        onState(State.Paused)
        // Frames queued during a network blip would otherwise wait for the screen to turn on and expire.
        val now = System.currentTimeMillis()
        outbox.removeAll { now - it.first > OUTBOX_TTL_MS }
        if (outbox.isNotEmpty()) {
            wakeLock?.acquire(DELIVERY_WAKE_MS)
            connect()
        }
    }

    /** Screen on, unlocked or app opened: connect now, without waiting out a backoff. */
    fun resume() {
        if (stopped) return
        val wasPaused = paused
        paused = false
        if (wakeLock?.isHeld == true) wakeLock.release()
        // Screen on, unlock and the app opening arrive together; let a socket already dialing finish.
        if (!wasPaused && socket != null) return
        reconnectNow()
    }

    fun stop() {
        stopped = true
        main.removeCallbacks(retry)
        socket?.cancel()
        socket = null
    }

    /** Drops the current socket and dials again now, e.g. after the active network changed. */
    fun reconnectNow() {
        if (stopped || paused) return
        backoffMs = 1_000
        connect()
    }

    fun send(frame: JSONObject) {
        val text = frame.toString()
        if (connected && socket?.send(text) == true) return
        outbox.addLast(System.currentTimeMillis() to text)
        while (outbox.size > 16) outbox.removeFirst()
        when {
            // The socket refused the frame, so it is closing; dial again instead of waiting for the next ping.
            connected -> reconnectNow()
            paused && socket == null -> {
                wakeLock?.acquire(DELIVERY_WAKE_MS)
                connect()
            }
        }
    }

    /** Binary frames are input and probe replies; they are never queued, a late one is worse than none. */
    fun sendBinary(packet: ByteArray) {
        if (connected) socket?.send(packet.toByteString())
    }

    private fun connect() {
        if (stopped) return
        main.removeCallbacks(retry)
        // A short delivery socket may still be writing frames; close() lets it finish them.
        if (connected) socket?.close(1000, "reconnecting") else socket?.cancel()
        connected = false
        if (!paused) onState(State.Connecting)
        // Only a lasting connection asks for the missed clipboard. A short one sends this phone's
        // newer copy instead, and the hub then drops what waited.
        // A queued clip of this phone's is newer than anything the hub kept, and sending it drops that.
        val ownClipQueued = outbox.any { (_, text) -> runCatching { JSONObject(text).optString("type") }.getOrNull() in CLIP_TYPES }
        val discard = prefs.discardPending
        val query = listOfNotNull(
            "pending=1".takeUnless { paused || ownClipQueued },
            "resume=1".takeIf { discard },
        ).joinToString("&")
        val url = account.webSocketUrl + if (query.isEmpty()) "" else "?$query"
        val request = Request.Builder().url(url).header("Authorization", "Bearer ${account.token}").build()
        val pinging = client.newBuilder().pingInterval(if (longKeepalive) LONG_PING_S else SHORT_PING_S, TimeUnit.SECONDS).build()
        lateinit var self: WebSocket
        self = pinging.newWebSocket(request, object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) = main.post {
                if (socket !== self) return@post
                val frame = runCatching { JSONObject(text) }.getOrNull() ?: return@post
                if (frame.optString("type") == "HELLO") {
                    if (discard) prefs.discardPending = false
                    val protocol = frame.optInt("protocol", 1)
                    if (protocol != HubTls.PROTOCOL) return@post halt("Hub protocol $protocol is incompatible. Update required.")
                    onHello(frame)
                }
                onFrame(frame)
            }.let {}

            override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                if (socket === self) onBinary(bytes.toByteArray())
            }

            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) = main.post {
                if (socket !== self) return@post
                when {
                    response?.code == 401 -> halt(REMOVED)
                    generateSequence(t) { it.cause }.any { it is HubTls.WrongCertificate } -> halt("Hub certificate has changed since registration")
                    else -> scheduleRetry(t.message ?: t.javaClass.simpleName)
                }
            }.let {}

            /** OkHttp waits for us to answer the hub's close frame; without this the link hangs half-closed. */
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) = main.post {
                webSocket.close(1000, null)
                if (socket !== self) return@post
                when (code) {
                    1000 -> if (paused) idle() else scheduleRetry("Connection closed (1000)")
                    4401 -> halt(REMOVED)
                    4000 -> scheduleRetry("Another connection took over")
                    else -> scheduleRetry("Connection closed ($code)")
                }
            }.let {}
        })
        socket = self
    }

    private fun onHello(frame: JSONObject) {
        val wasConnected = connected
        connected = true
        backoffMs = 1_000
        longKeepalive = frame.optInt("idleTimeout", 0) >= LONG_PING_S + 60
        val now = System.currentTimeMillis()
        while (outbox.isNotEmpty()) {
            val (queuedAt, text) = outbox.removeFirst()
            if (now - queuedAt <= OUTBOX_TTL_MS) socket?.send(text)
        }
        if (paused) {
            // Delivered; close once the queued frames are written. The hub's close reply ends it in idle().
            if (!wasConnected) socket?.close(1000, "delivered")
            return
        }
        val peers = frame.optJSONArray("peers")
        val labels = (0 until (peers?.length() ?: 0)).map { peers!!.getJSONObject(it).optString("label") }
        onState(State.Connected(labels))
    }

    /** A paused link's short socket ended. Keep the CPU up only while frames still wait. */
    private fun idle() {
        connected = false
        socket = null
        val now = System.currentTimeMillis()
        outbox.removeAll { now - it.first > OUTBOX_TTL_MS }
        if (outbox.isNotEmpty()) return scheduleRetry("Items still waiting to send")
        if (wakeLock?.isHeld == true) wakeLock.release()
        onState(State.Paused)
    }

    private fun halt(reason: String) {
        Log.i(TAG, "hub link stopped: $reason")
        stopped = true
        connected = false
        main.removeCallbacks(retry)
        socket?.cancel()
        socket = null
        onState(State.Stopped(reason))
    }

    private fun scheduleRetry(reason: String) {
        if (stopped) return
        connected = false
        socket = null
        if (paused) {
            val now = System.currentTimeMillis()
            outbox.removeAll { now - it.first > OUTBOX_TTL_MS }
            if (outbox.isEmpty()) return idle()
        }
        Log.i(TAG, "hub link down: $reason; retry in ${backoffMs}ms")
        onState(State.Waiting(reason))
        main.postDelayed(retry, backoffMs)
        backoffMs = (backoffMs * 2).coerceAtMost(15_000)
    }

    companion object {
        private const val TAG = "LiteBridge"
        const val OUTBOX_TTL_MS = 60_000L
        private const val SHORT_PING_S = 60L
        private const val LONG_PING_S = 270L
        private const val DELIVERY_WAKE_MS = 20_000L
        private val CLIP_TYPES = setOf("CLIP_TEXT", "CLIP_FILE_OFFER")
        const val REMOVED = "This device was removed from the hub"
    }
}
