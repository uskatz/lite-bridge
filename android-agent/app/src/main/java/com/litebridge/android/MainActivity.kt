package com.litebridge.android

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.app.AppOpsManager
import android.content.ComponentName
import android.content.Intent
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.graphics.Rect
import android.graphics.Typeface
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.Process
import android.provider.Settings
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.Switch
import android.widget.Toast
import org.json.JSONObject
import kotlin.concurrent.thread

/** Hub connection, the devices on the hub, feature switches, and the permissions each feature needs. */
class MainActivity : Activity() {
    private lateinit var prefs: Prefs
    private lateinit var ui: Ui
    private lateinit var content: MaxWidthColumn
    private lateinit var address: EditText
    private lateinit var enrollName: EditText
    private lateinit var rename: EditText
    private var enrollError: String? = null
    private var enrolling = false
    private var reachedHost = false
    private val main = Handler(Looper.getMainLooper())

    private class Requirement(
        val title: String,
        val detail: String,
        val granted: Boolean,
        val extra: Pair<String, () -> Unit>? = null,
        val fix: () -> Unit,
    )

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        prefs = Prefs(this)
        ui = Ui(this, Palette(this))
        window.decorView.setBackgroundColor(ui.palette.background)

        address = ui.field("100.101.102.103 or hub.tailnet.ts.net", password = false).apply { setText(prefs.lastAddress.orEmpty()) }
        enrollName = ui.field("", password = false).apply { setText(defaultName()) }
        rename = ui.field("Connect to edit", password = false)

        content = MaxWidthColumn(this, ui.dp(560))
        val gutter = ui.dp(16)
        val scroll = ScrollView(this).apply {
            isFillViewport = true
            addView(content)
        }
        // The scroll view itself stops at the status bar so scrolled text never runs under the clock.
        scroll.setOnApplyWindowInsetsListener { view, insets ->
            val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout() or WindowInsets.Type.ime())
            view.setPadding(0, bars.top, 0, 0)
            content.basePadding = Rect(bars.left + gutter, ui.dp(24), bars.right + gutter, bars.bottom + ui.dp(24))
            insets
        }
        setContentView(scroll)
    }

    override fun onResume() {
        super.onResume()
        if (prefs.account != null && prefs.enabled && !BridgeService.running) BridgeService.start(this)
        BridgeService.wake()
        BridgeService.statusListener = { runOnUiThread { render() } }
        BridgeService.devicesListener = { runOnUiThread { render() } }
        ShizukuClipboard.stateListener = { runOnUiThread { render() } }
        Updates.listener = { runOnUiThread { render() } }
        if (System.currentTimeMillis() - Updates.lastChecked > UPDATE_RECHECK_MS) Updates.refresh(this, quietly = true)
        BridgeService.refreshShizuku()
        render()
    }

    override fun onPause() {
        BridgeService.statusListener = null
        BridgeService.devicesListener = null
        ShizukuClipboard.stateListener = null
        Updates.listener = null
        super.onPause()
    }

    /** Rebuilds the screen from current state. The text fields are kept, so typing survives a refresh. */
    private fun render() {
        val p = ui.palette
        val account = prefs.account
        listOf(address, enrollName, rename).forEach { (it.parent as? ViewGroup)?.removeView(it) }
        content.removeAllViews()
        content.addView(ui.text("LiteBridge", 30f, bold = true))
        content.addView(ui.text("Share your clipboard and verification codes across devices", 14f, p.muted).apply { setPadding(0, ui.dp(2), 0, ui.dp(16)) })

        val status = BridgeService.status
        val statusRow = LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            addView(ui.dot(p.tone(status.tone)))
            addView(ui.text(status.text, 17f, bold = true))
        }
        val hubLine = account?.let { "Hub ${it.display}" } ?: "Enter the hub address to connect"
        val statusViews = mutableListOf<View>(statusRow, ui.text(hubLine, 13f, p.muted))
        if (account != null) {
            val on = BridgeService.running
            statusViews += ui.button(if (on) "Pause sync" else "Resume sync", filled = !on) {
                if (on) BridgeService.turnOff(this) else BridgeService.turnOn(this)
                render()
            }
        }
        content.addView(ui.card(ui.column(6, *statusViews.toTypedArray())))

        if (account == null) {
            content.addView(ui.sectionTitle("Hub connection"))
            content.addView(enrollCard())
        } else {
            content.addView(ui.sectionTitle("Hub"))
            content.addView(hubCard(account))
            content.addView(ui.sectionTitle("Registered devices"))
            content.addView(devicesCard(account))
            content.addView(ui.sectionTitle("Features"))
            content.addView(featuresCard())
        }

        content.addView(ui.sectionTitle("Setup checklist"))
        content.addView(ui.card(*requirements().map(::row).toTypedArray()))
        content.addView(ui.sectionTitle("How to use LiteBridge"))
        content.addView(ui.card(
            ui.text("To send copied items automatically, start Shizuku. Otherwise, choose ‘Send to computer’ in the Share menu or tap ‘Send clipboard’ in Quick Settings.", 14f, p.muted),
            ui.text("Add the LiteBridge tile to Quick Settings to turn it on or off with one tap.", 14f, p.muted),
            ui.text("Copy something on another device to put it on this phone’s clipboard.", 14f, p.muted),
        ))
        content.addView(ui.sectionTitle("Updates"))
        content.addView(updateCard())
    }

    private fun updateCard(): View {
        val p = ui.palette
        val state = Updates.state
        val status = when (state) {
            Updates.State.Idle -> "Not checked"
            Updates.State.Checking -> "Checking…"
            Updates.State.UpToDate -> "Up to date"
            is Updates.State.Available -> "New version ${state.update.version}"
            is Updates.State.Installing -> "Downloading ${state.update.version}…"
            is Updates.State.Failed -> state.message
        }
        val views = mutableListOf<View>(
            ui.text("LiteBridge ${Updates.current(this)}", 15f, bold = true),
            ui.text(status, 14f, if (state is Updates.State.Failed) p.problem else p.muted),
        )
        Updates.installable?.summary?.let { views += ui.text(it, 13f, p.muted) }
        when {
            Updates.installable != null -> views += ui.button("Install update", filled = true) { Updates.install(this) }
            state != Updates.State.Checking && state !is Updates.State.Installing ->
                views += ui.button("Check for updates", filled = false) { Updates.refresh(this) }
        }
        return ui.card(*views.toTypedArray())
    }

    private fun enrollCard(): View {
        val p = ui.palette
        val views = mutableListOf<View>(
            ui.text("Welcome to LiteBridge", 22f, p.muted),
            ui.labeled("Hub address", address),
            ui.labeled("Phone name", enrollName),
            ui.text("Choose Host on your computer. Enter the address shown there, then approve this phone in LiteBridge on that computer.", 13f, p.muted),
        )
        enrollError?.let { views += ui.text(it, 14f, p.problem) }
        views += ui.button(when { !enrolling -> "Connect"; reachedHost -> "Approve on your host device"; else -> "Checking host…" }, filled = true) { if (!enrolling) enroll() }
        return ui.card(*views.toTypedArray())
    }

    private fun hubCard(account: HubAccount): View {
        val thisDevice = BridgeService.devices.firstOrNull { it.id == account.deviceId }
        if (!rename.hasFocus()) rename.setText(thisDevice?.label.orEmpty())
        rename.isEnabled = thisDevice != null
        val renameRow = LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            addView(rename, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = ui.dp(8) })
            addView(ui.button("Save", filled = false) {
                val label = rename.text.toString().trim()
                if (label.isNotEmpty() && label != thisDevice?.label) {
                    BridgeService.sendNow(JSONObject().put("type", "DEVICE_RENAME").put("label", label))
                    rename.clearFocus()
                }
            })
        }
        val fingerprint = ui.text(account.fingerprint.take(32).chunked(4).joinToString(" "), 13f, ui.palette.muted).apply { typeface = Typeface.MONOSPACE }
        val views = mutableListOf<View>(ui.labeled("Phone name", renameRow), ui.labeled("Certificate fingerprint", fingerprint))
        if (BridgeService.status.stopped) views += ui.button("Register again", filled = true) { forgetHub(account, notifyHub = false) }
        views += ui.button("Disconnect from hub", filled = false) {
            AlertDialog.Builder(this)
                .setTitle("Disconnect from the hub?")
                .setMessage("This removes your phone and deletes its token. Enter the hub address again to reconnect.")
                .setPositiveButton("Disconnect") { _, _ -> forgetHub(account, notifyHub = true) }
                .setNegativeButton("Cancel", null)
                .show()
        }
        return ui.card(*views.toTypedArray())
    }

    private fun devicesCard(account: HubAccount): View {
        val p = ui.palette
        val others = BridgeService.devices.filter { it.id != account.deviceId }
        if (others.isEmpty()) {
            val text = if (BridgeService.devices.isEmpty()) "Connect to the hub to see devices." else "No other devices yet. Enter the same hub address on your computer."
            return ui.card(ui.text(text, 14f, p.muted))
        }
        return ui.card(*others.map(::deviceRow).toTypedArray())
    }

    private fun deviceRow(device: Device) = LinearLayout(this).apply {
        val p = ui.palette
        gravity = Gravity.CENTER_VERTICAL
        val kind = when (device.platform) { "mac" -> "Mac"; "windows" -> "PC"; else -> "Phone" }
        addView(ui.column(2, ui.text(device.label, 15f, bold = true), ui.text(kind, 13f, p.muted)),
            LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        addView(ui.dot(if (device.online) p.ok else p.muted))
        addView(ui.text(if (device.online) "Online" else "Offline", 13f, p.muted).apply { setPadding(0, 0, ui.dp(12), 0) })
        addView(ui.button("Remove", filled = false) {
            AlertDialog.Builder(this@MainActivity)
                .setTitle("Remove ${device.label} from the hub?")
                .setMessage("This device will disconnect immediately and must register again to reconnect.")
                .setPositiveButton("Remove") { _, _ -> BridgeService.sendNow(JSONObject().put("type", "DEVICE_REMOVE").put("id", device.id)) }
                .setNegativeButton("Cancel", null)
                .show()
        }.apply {
            minHeight = ui.dp(36)
            setPadding(ui.dp(14), ui.dp(6), ui.dp(14), ui.dp(6))
        })
    }

    private fun featuresCard(): View {
        val f = prefs.features
        return ui.card(
            toggle("Share clipboard text", f.text) { prefs.features = prefs.features.copy(text = it) },
            toggle("Share images and files", f.files) { prefs.features = prefs.features.copy(files = it) },
            toggle("Send verification codes", f.otp) { prefs.features = prefs.features.copy(otp = it) },
            toggle("Notify me when items arrive", f.notifications) { prefs.features = prefs.features.copy(notifications = it) },
        )
    }

    private fun toggle(label: String, checked: Boolean, onChange: (Boolean) -> Unit) = Switch(this).apply {
        text = label
        textSize = 15f
        setTextColor(ui.palette.text)
        isChecked = checked
        minHeight = ui.dp(40)
        setOnCheckedChangeListener { _, value -> onChange(value) }
    }

    private fun enroll() {
        val addressText = address.text.toString()
        val label = enrollName.text.toString().trim().ifEmpty { defaultName() }
        reachedHost = false
        enrolling = true
        enrollError = null
        render()
        thread {
            val result = runCatching {
                HubTls.enroll(addressText, label) {
                    runOnUiThread { reachedHost = true; render() }
                }
            }
            runOnUiThread {
                enrolling = false
                result.onSuccess {
                    val account = it
                    runCatching { prefs.account = account }.onSuccess {
                        prefs.enabled = true
                        BridgeService.start(this, reload = true)
                    }.onFailure { enrollError = "Android Keystore could not save this connection. Unlock the phone and try again." }
                }.onFailure { enrollError = it.message }
                render()
            }
        }
    }

    /** Removes this phone on the hub when asked and connected, then forgets the token here. */
    private fun forgetHub(account: HubAccount, notifyHub: Boolean) {
        if (notifyHub) BridgeService.sendNow(JSONObject().put("type", "DEVICE_REMOVE").put("id", account.deviceId))
        main.postDelayed({
            prefs.account = null
            BridgeService.stop(this)
            render()
        }, if (notifyHub) 500L else 0L)
    }

    private fun defaultName() = Settings.Global.getString(contentResolver, Settings.Global.DEVICE_NAME) ?: Build.MODEL

    private fun requirements(): List<Requirement> {
        val listener = ComponentName(this, OtpListener::class.java)
        return listOf(
            Requirement("Show notifications", "Show connection status and incoming items",
                checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) {
                // Android stops showing the dialog after two refusals; then only app settings can grant it.
                if (!prefs.notificationPermissionAsked || shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS)) {
                    prefs.notificationPermissionAsked = true
                    requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 0)
                } else {
                    startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, packageName))
                }
            },
            notificationAccess(listener),
            sensitiveNotifications(listener),
            shizukuRequirement(),
            Requirement("Unrestricted battery use", "Stay connected in the background",
                getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(packageName)) {
                startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName")))
            },
        )
    }

    private fun notificationAccess(listener: ComponentName): Requirement {
        val granted = Settings.Secure.getString(contentResolver, "enabled_notification_listeners").orEmpty().contains(listener.flattenToString())
        val viaShizuku = ShizukuClipboard.state == ShizukuClipboard.State.WATCHING
        val restricted = !viaShizuku && installedFromFile()
        val detail = when {
            viaShizuku -> "Find codes in text and app notifications. Enable with Shizuku."
            restricted -> "Find codes in text and app notifications. If blocked, open App info → ⋮ → Allow restricted settings and try again."
            else -> "Find verification codes in text and app notifications"
        }
        val appInfo = "Open app info" to { startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName"))) }
        return Requirement("Notification access", detail, granted, appInfo.takeIf { restricted }) {
            when {
                grantWithShizuku(listener) -> Unit
                else -> startActivity(
                    Intent(Settings.ACTION_NOTIFICATION_LISTENER_DETAIL_SETTINGS)
                        .putExtra(Settings.EXTRA_NOTIFICATION_LISTENER_COMPONENT_NAME, listener.flattenToString()),
                )
            }
        }
    }

    /** Android 15 hides OTP text from listeners unless a shell-only app op allows it. */
    private fun sensitiveNotifications(listener: ComponentName): Requirement {
        val granted = Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM ||
            getSystemService(AppOpsManager::class.java)
                .unsafeCheckOpNoThrow("android:receive_sensitive_notifications", Process.myUid(), packageName) == AppOpsManager.MODE_ALLOWED
        return Requirement("Read hidden codes", "Android 15 and later hide codes. Requires Shizuku.", granted) {
            if (grantWithShizuku(listener)) return@Requirement
            AlertDialog.Builder(this)
                .setTitle("Shizuku required")
                .setMessage("Android 15 and later hide notification text containing codes. Only the system shell can grant access. Start Shizuku under ‘Send copied items automatically’ and try again.\n\nAlternatively, use ADB:\n$GRANT_SENSITIVE")
                .setPositiveButton("OK", null)
                .show()
        }
    }

    /** True when Shizuku handled it, whether it worked or reported why not. */
    private fun grantWithShizuku(listener: ComponentName): Boolean {
        val error = BridgeService.grantNotificationAccess(listener.flattenToString()) ?: return false
        Toast.makeText(this, error.ifEmpty { "Notification access enabled" }, Toast.LENGTH_LONG).show()
        main.postDelayed({ render() }, 500)
        return true
    }

    /**
     * Apps installed from a file rather than a store start with restricted settings, which block
     * notification access until the user allows them in App info. The app cannot read whether
     * that already happened, so this only says where the app came from.
     */
    private fun installedFromFile(): Boolean {
        val source = runCatching { packageManager.getInstallSourceInfo(packageName).packageSource }.getOrNull()
        return source == PackageInstaller.PACKAGE_SOURCE_LOCAL_FILE || source == PackageInstaller.PACKAGE_SOURCE_DOWNLOADED_FILE
    }

    private fun shizukuRequirement(): Requirement {
        val state = ShizukuClipboard.state
        val detail = listOfNotNull(state.detail, ShizukuClipboard.reason).joinToString(" · ")
        return Requirement("Send copied items automatically", detail, state == ShizukuClipboard.State.WATCHING) {
            when (state) {
                ShizukuClipboard.State.NOT_INSTALLED ->
                    startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("https://play.google.com/store/apps/details?id=${ShizukuClipboard.PACKAGE}")))
                ShizukuClipboard.State.NOT_RUNNING ->
                    packageManager.getLaunchIntentForPackage(ShizukuClipboard.PACKAGE)?.let(::startActivity)
                ShizukuClipboard.State.NO_PERMISSION -> ShizukuClipboard.requestPermission()
                else -> BridgeService.refreshShizuku()
            }
        }
    }

    private fun row(requirement: Requirement): LinearLayout {
        val p = ui.palette
        val labels = ui.column(2, ui.text(requirement.title, 15f, bold = true), ui.text(requirement.detail, 13f, p.muted))
        requirement.extra?.takeIf { !requirement.granted }?.let { (label, open) ->
            labels.addView(ui.button(label, filled = false, onClick = open).apply {
                minHeight = ui.dp(36)
                setPadding(ui.dp(14), ui.dp(6), ui.dp(14), ui.dp(6))
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ui.dp(8) })
        }
        val trailing = if (requirement.granted) {
            ui.text("On", 13f, p.ok, bold = true)
        } else {
            ui.button("Set up", filled = true, onClick = requirement.fix).apply {
                minHeight = ui.dp(40)
                setPadding(ui.dp(16), ui.dp(8), ui.dp(16), ui.dp(8))
            }
        }
        return LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, ui.dp(8), 0, ui.dp(8))
            addView(labels, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = ui.dp(12) })
            addView(trailing)
        }
    }

    companion object {
        private const val UPDATE_RECHECK_MS = 60 * 60 * 1000L
        private const val LISTENER = "com.litebridge.android/.OtpListener"
        /** The listener only sees unredacted text after it rebinds, hence the disallow/allow pair. */
        const val GRANT_SENSITIVE = "adb shell appops set com.litebridge.android RECEIVE_SENSITIVE_NOTIFICATIONS allow && " +
            "adb shell cmd notification disallow_listener $LISTENER && adb shell cmd notification allow_listener $LISTENER"
    }
}
