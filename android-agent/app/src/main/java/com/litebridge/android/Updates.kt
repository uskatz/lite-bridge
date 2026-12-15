package com.litebridge.android

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONObject
import java.io.File
import kotlin.concurrent.thread

/**
 * Finds newer releases on GitHub and installs their APK through Android's package installer.
 * Android accepts the update only when it is signed with the same key as the installed app.
 */
object Updates {
    data class Update(val version: String, val notes: String, val url: String, val size: Long) {
        /** The first line of the release notes as plain text: Markdown links keep their words, emphasis goes. */
        val summary: String?
            get() = notes.lineSequence().firstOrNull { it.isNotBlank() }
                ?.replace(Regex("""\[([^\]]+)]\([^)]*\)"""), "$1")?.replace("**", "")
    }

    sealed interface State {
        data object Idle : State
        data object Checking : State
        data object UpToDate : State
        data class Available(val update: Update) : State
        data class Installing(val update: Update) : State
        /** [update] is set when installing it failed, so it can be tried again. */
        data class Failed(val message: String, val update: Update? = null) : State
    }

    @Volatile var state: State = State.Idle
        private set
    @Volatile var lastChecked = 0L
        private set
    var listener: (() -> Unit)? = null

    private const val LATEST = "https://api.github.com/repos/uskatz/lite-bridge/releases/latest"
    private val client by lazy { OkHttpClient() }

    fun current(context: Context): String = context.packageManager.getPackageInfo(context.packageName, 0).versionName.orEmpty()

    /** [onFound] runs on a background thread when a newer release exists. `quietly` keeps a failed check from showing. */
    fun refresh(context: Context, quietly: Boolean = false, onFound: (Update) -> Unit = {}) {
        if (state == State.Checking || state is State.Installing) return
        val previous = state
        val current = current(context)
        publish(State.Checking)
        thread(name = "update-check") {
            val result = runCatching {
                val request = Request.Builder().url(LATEST).header("Accept", "application/vnd.github+json").build()
                client.newCall(request).execute().use { response ->
                    check(response.isSuccessful) { "GitHub returned ${response.code}" }
                    newer(response.body!!.string(), current)
                }
            }
            result.onSuccess { update ->
                lastChecked = System.currentTimeMillis()
                publish(update?.let { State.Available(it) } ?: State.UpToDate)
                update?.let(onFound)
            }.onFailure {
                publish(if (quietly) previous else State.Failed("Update check failed: ${it.message}"))
            }
        }
    }

    val installable: Update?
        get() = when (val state = state) {
            is State.Available -> state.update
            is State.Failed -> state.update
            else -> null
        }

    /** Downloads the APK and hands it to the package installer, which asks the user to confirm. */
    fun install(context: Context) {
        val update = installable ?: return
        val app = context.applicationContext
        if (!app.packageManager.canRequestPackageInstalls()) {
            publish(State.Failed("Allow ‘Install unknown apps’ and try again.", update))
            app.startActivity(
                Intent(android.provider.Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, android.net.Uri.parse("package:${app.packageName}"))
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            )
            return
        }
        publish(State.Installing(update))
        thread(name = "update-install") {
            runCatching {
                val apk = File(app.cacheDir, "update.apk")
                client.newCall(Request.Builder().url(update.url).build()).execute().use { response ->
                    check(response.isSuccessful) { "Download failed (HTTP ${response.code})" }
                    apk.outputStream().use { response.body!!.byteStream().copyTo(it) }
                }
                check(apk.length() == update.size) { "Downloaded file size doesn’t match" }
                commit(app, apk)
            }.onFailure { publish(State.Failed("Update failed: ${it.message}", update)) }
        }
    }

    private fun commit(context: Context, apk: File) {
        val installer = context.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(context.packageName)
            setSize(apk.length())
            setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
        }
        val id = installer.createSession(params)
        installer.openSession(id).use { session ->
            session.openWrite("LiteBridge.apk", 0, apk.length()).use { out ->
                apk.inputStream().use { it.copyTo(out) }
                session.fsync(out)
            }
            // Mutable so the installer can add its status; explicit, so only our receiver gets it.
            val result = PendingIntent.getBroadcast(
                context, id, Intent(context, UpdateResult::class.java),
                PendingIntent.FLAG_MUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            session.commit(result.intentSender)
        }
        apk.delete()
        // The installer reports back only if its screen was answered; leaving it must not strand the button.
        (state as? State.Installing)?.let { publish(State.Available(it.update)) }
    }

    internal fun failed(message: String) = publish(State.Failed(message, (state as? State.Installing)?.update ?: installable))

    private fun publish(state: State) {
        this.state = state
        listener?.invoke()
    }

    /** The release in GitHub's latest-release JSON when it is newer than [current] and has an APK on github.com. */
    fun newer(json: String, current: String): Update? {
        val release = JSONObject(json)
        val version = release.optString("tag_name").removePrefix("v")
        if (!isNewer(version, current)) return null
        val assets = release.optJSONArray("assets") ?: return null
        val apk = (0 until assets.length()).map(assets::getJSONObject).firstOrNull { it.optString("name").endsWith(".apk") } ?: return null
        val url = apk.optString("browser_download_url")
        if (!url.startsWith("https://github.com/")) return null
        return Update(version, release.optString("body"), url, apk.optLong("size"))
    }

    fun isNewer(candidate: String, current: String): Boolean {
        val a = parts(candidate) ?: return false
        val b = parts(current) ?: return false
        for (i in 0 until maxOf(a.size, b.size)) {
            val x = a.getOrElse(i) { 0 }
            val y = b.getOrElse(i) { 0 }
            if (x != y) return x > y
        }
        return false
    }

    private fun parts(version: String): List<Int>? =
        version.removePrefix("v").split(".").map { it.toIntOrNull() ?: return null }
}

/** The package installer's answer: ask the user to confirm, or report why it failed. */
class UpdateResult : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION ->
                intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                    ?.let { context.startActivity(it.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
            PackageInstaller.STATUS_SUCCESS -> Unit
            else -> Updates.failed("Update failed: ${intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: "Unknown error"}")
        }
    }
}
