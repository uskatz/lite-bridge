package com.litebridge.android

import android.content.ClipData
import android.content.ClipDescription
import android.os.Binder
import android.os.IBinder
import android.os.Parcel
import android.os.ParcelFileDescriptor
import android.os.Process
import java.lang.reflect.Method
import java.lang.reflect.Proxy
import kotlin.concurrent.thread
import kotlin.system.exitProcess

/**
 * Shizuku user service. Lives in its own process with the shell user's identity, which Android
 * lets read the clipboard while another app is in front. The hidden IClipboard methods change
 * arguments between releases, so they are found by name and filled by parameter type.
 */
class ClipWatcherService : IClipWatcher.Stub() {
    private val clipboard: Any
    private val getPrimaryClip: Method
    private val addListener: Method
    private var callback: IClipCallback? = null
    private var lastKey: String? = null
    private var lastAt = 0L

    /** The clipboard calls onPrimaryClipChanged as the first transaction of this binder. */
    private val listenerBinder = object : Binder() {
        override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
            if (code != FIRST_CALL_TRANSACTION) return super.onTransact(code, data, reply, flags)
            runCatching { onChanged() }.onFailure { callback?.onError("Can’t read clipboard: ${it.cause ?: it}") }
            return true
        }
    }.apply { attachInterface(null, LISTENER_DESCRIPTOR) }

    init {
        val binder = Class.forName("android.os.ServiceManager").getMethod("getService", String::class.java)
            .invoke(null, "clipboard") as IBinder
        clipboard = Class.forName("android.content.IClipboard\$Stub").getMethod("asInterface", IBinder::class.java)
            .invoke(null, binder)!!
        val methods = clipboard.javaClass.methods
        getPrimaryClip = methods.single { it.name == "getPrimaryClip" }
        addListener = methods.single { it.name == "addPrimaryClipChangedListener" }
    }

    override fun watch(callback: IClipCallback) {
        val first = this.callback == null
        this.callback = callback
        if (!first) return
        val iface = Class.forName(LISTENER_DESCRIPTOR)
        val listener = Proxy.newProxyInstance(iface.classLoader, arrayOf(iface)) { _, method, _ ->
            if (method.name == "asBinder") listenerBinder else null
        }
        addListener.invoke(clipboard, *arguments(addListener, listener))
    }

    override fun destroy() {
        input.close()
        exitProcess(0)
    }

    private val input = UhidInput()

    override fun input(packet: ByteArray) {
        if (packet.size >= 3 && packet[0].toInt() == PHONE_KEY) {
            val keyCode = (packet[1].toInt() and 0xFF) shl 8 or (packet[2].toInt() and 0xFF)
            runCatching { PhoneKeys.press(keyCode) }.onFailure { callback?.onError("Can’t send phone key: $it") }
            return
        }
        runCatching { input.handle(packet) }.onFailure { callback?.onError("Can’t create input device: $it") }
    }

    override fun endInput() = input.close()

    /** The listener only gets unredacted text after it rebinds, hence disallow before allow. */
    override fun grantNotificationAccess(packageName: String, listener: String): String = listOf(
        listOf("appops", "set", packageName, "RECEIVE_SENSITIVE_NOTIFICATIONS", "allow"),
        listOf("cmd", "notification", "disallow_listener", listener),
        listOf("cmd", "notification", "allow_listener", listener),
    ).firstNotNullOfOrNull { command ->
        val process = ProcessBuilder(command).redirectErrorStream(true).start()
        val output = process.inputStream.bufferedReader().readText().trim()
        if (process.waitFor() == 0) null else "${command.joinToString(" ")}: $output"
    }.orEmpty()

    private fun onChanged() {
        // Null while the device is locked; nobody copies then, so there is nothing to miss.
        val clip = getPrimaryClip.invoke(clipboard, *arguments(getPrimaryClip, null)) as ClipData? ?: return
        val extras = clip.description.extras
        if (extras?.getBoolean(ClipFiles.EXTRA_FROM_LITEBRIDGE) == true) return
        if (extras?.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE) == true) return
        val item = clip.takeIf { it.itemCount > 0 }?.getItemAt(0) ?: return
        val imageType = (0 until clip.description.mimeTypeCount).map(clip.description::getMimeType)
            .firstOrNull { it.startsWith("image/") }
        val uri = item.uri
        if (uri != null && uri.scheme == "content" && imageType != null) {
            if (isFresh("image:$uri")) streamImage(uri.toString(), imageType)
            return
        }
        val text = item.text?.toString()?.takeIf { it.isNotEmpty() } ?: return
        if (isFresh("text:$text")) callback?.onText(text)
    }

    /** One copy fires the listener twice on Android 15 and 17. */
    @Synchronized
    private fun isFresh(key: String): Boolean {
        val now = System.currentTimeMillis()
        if (key == lastKey && now - lastAt < DUPLICATE_WINDOW_MS) return false
        lastKey = key
        lastAt = now
        return true
    }

    /**
     * Reading the clip granted the shell user access to its URI. `content read` opens it as the shell
     * user on every release; the app process could not, since the grant is not its own.
     */
    private fun streamImage(uri: String, mimeType: String) {
        val (source, sink) = ParcelFileDescriptor.createPipe()
        val process = ProcessBuilder("content", "read", "--uri", uri).redirectError(java.io.File("/dev/null")).start()
        thread(name = "clip-image") {
            runCatching {
                ParcelFileDescriptor.AutoCloseOutputStream(sink).use { out -> process.inputStream.use { it.copyTo(out) } }
            }
            process.destroy()
        }
        try {
            callback?.onImage(source, mimeType)
        } finally {
            source.close()
        }
    }

    /** First String is the calling package, later Strings (attribution tags) are null, the first int is the user. */
    private fun arguments(method: Method, first: Any?): Array<Any?> {
        var strings = 0
        var ints = 0
        return method.parameterTypes.mapIndexed { index, type ->
            when {
                index == 0 && first != null -> first
                type == String::class.java -> if (strings++ == 0) SHELL_PACKAGE else null
                type == Int::class.javaPrimitiveType -> if (ints++ == 0) Process.myUid() / 100_000 else 0
                else -> null
            }
        }.toTypedArray()
    }

    companion object {
        private const val LISTENER_DESCRIPTOR = "android.content.IOnPrimaryClipChangedListener"
        private const val SHELL_PACKAGE = "com.android.shell"
        private const val DUPLICATE_WINDOW_MS = 1_500L
        private const val PHONE_KEY = 0x05
    }
}
