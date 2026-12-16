package com.litebridge.android

import android.content.Context
import java.net.URI
import android.util.Base64
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

private object TokenVault {
    private const val ALIAS = "LiteBridgeHubTokenV1"
    private const val TRANSFORM = "AES/GCM/NoPadding"

    @Synchronized
    private fun key(create: Boolean): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        check(create)
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256).build())
        return generator.generateKey()
    }

    fun seal(token: String, fingerprint: String): String {
        val cipher = Cipher.getInstance(TRANSFORM)
        cipher.init(Cipher.ENCRYPT_MODE, key(true))
        cipher.updateAAD(fingerprint.toByteArray())
        check(cipher.iv.size == 12)
        return Base64.encodeToString(cipher.iv + cipher.doFinal(token.toByteArray()), Base64.NO_WRAP)
    }

    fun open(value: String, fingerprint: String): String {
        val data = Base64.decode(value, Base64.NO_WRAP)
        val cipher = Cipher.getInstance(TRANSFORM)
        cipher.init(Cipher.DECRYPT_MODE, key(false), GCMParameterSpec(128, data, 0, 12))
        cipher.updateAAD(fingerprint.toByteArray())
        return cipher.doFinal(data, 12, data.size - 12).decodeToString()
    }
}

/** Everything needed to reach this device's hub. Written once at enrollment. */
data class HubAccount(val base: String, val fingerprint: String, val deviceId: String, val token: String) {
    val webSocketUrl: String get() = "wss" + base.removePrefix("https") + "/v1/ws"
    val display: String get() = base.removePrefix("https://")

    fun url(path: String) = "$base/$path"
}

/** What the user can switch off. Each switch covers both directions. */
data class Features(val text: Boolean = true, val files: Boolean = true, val otp: Boolean = true, val notifications: Boolean = true)

/** App-private storage (backups are disabled), so the token never leaves the phone. */
class Prefs(context: Context) {
    private val prefs = context.getSharedPreferences("litebridge", Context.MODE_PRIVATE)

    var account: HubAccount?
        get() {
            val base = prefs.getString("hubBase", null) ?: return null
            val fingerprint = prefs.getString("fingerprint", null) ?: return null
            val sealed = prefs.getString("sealedToken", null)
            val token = if (sealed != null) {
                runCatching { TokenVault.open(sealed, fingerprint) }.getOrNull() ?: return null
            } else {
                val legacy = prefs.getString("token", null) ?: return null
                // Migrate only after successful encryption. Never discard an existing usable link.
                runCatching {
                    val wrapped = TokenVault.seal(legacy, fingerprint)
                    prefs.edit().putString("sealedToken", wrapped).remove("token").apply()
                }
                legacy
            }
            return HubAccount(
                base,
                prefs.getString("fingerprint", null) ?: return null,
                prefs.getString("deviceId", null) ?: return null,
                token,
            )
        }
        set(value) {
            prefs.edit().apply {
                if (value == null) {
                    remove("hubBase"); remove("fingerprint"); remove("deviceId"); remove("token"); remove("sealedToken")
                } else {
                    putString("hubBase", value.base)
                    putString("fingerprint", value.fingerprint)
                    putString("deviceId", value.deviceId)
                    putString("sealedToken", TokenVault.seal(value.token, value.fingerprint))
                    remove("token")
                    putString("hubAddress", value.display)
                }
            }.apply()
        }

    /** The last address typed, kept to fill in the form after leaving a hub. v0.1 stored it under the same key. */
    val lastAddress: String? get() = prefs.getString("hubAddress", null)

    var features: Features
        get() = Features(
            text = prefs.getBoolean("feature.text", true),
            files = prefs.getBoolean("feature.files", true),
            otp = prefs.getBoolean("feature.otp", true),
            notifications = prefs.getBoolean("feature.notifications", true),
        )
        set(value) = prefs.edit()
            .putBoolean("feature.text", value.text)
            .putBoolean("feature.files", value.files)
            .putBoolean("feature.otp", value.otp)
            .putBoolean("feature.notifications", value.notifications)
            .apply()

    /** Clear missed items once after a manual pause, including across process death. */
    var discardPending: Boolean
        get() = prefs.getBoolean("discardPending", false)
        set(value) = prefs.edit().putBoolean("discardPending", value).apply()

    /** Manual pause lasts until resume or the next reboot. */
    var enabled: Boolean
        get() = prefs.getBoolean("enabled", true)
        set(value) = prefs.edit().putBoolean("enabled", value).apply()

    /** Android only shows the notification permission dialog twice; after that the app settings page is the way. */
    var notificationPermissionAsked: Boolean
        get() = prefs.getBoolean("notificationPermissionAsked", false)
        set(value) = prefs.edit().putBoolean("notificationPermissionAsked", value).apply()

    /** Set once Shizuku watched the clipboard, so a reboot that stops Shizuku is worth a notification. */
    var shizukuUsed: Boolean
        get() = prefs.getBoolean("shizukuUsed", false)
        set(value) = prefs.edit().putBoolean("shizukuUsed", value).apply()

    companion object {
        const val DEFAULT_PORT = 18420

        /** Turns `100.x.y.z`, `host:port` or any http/ws URL into the hub's HTTPS base URL. */
        fun hubBase(address: String): String? {
            var text = java.text.Normalizer.normalize(address, java.text.Normalizer.Form.NFKC)
                .filterNot { it.category == CharCategory.FORMAT }
                .trim().replace('。', '.').replace('٫', '.')
                .map { if (it.isDigit()) it.digitToInt().digitToChar() else it }.joinToString("")
                .replace(Regex("""\s*([.:])\s*"""), "$1")
            if (text.isEmpty()) return null
            if ("://" !in text) text = "https://$text"
            val uri = runCatching { URI(text) }.getOrNull() ?: return null
            if (uri.scheme?.lowercase() !in setOf("http", "https", "ws", "wss")) return null
            if (uri.userInfo != null || uri.query != null || uri.fragment != null ||
                uri.path.orEmpty() !in setOf("", "/")) return null
            val host = uri.host ?: return null
            val port = if (uri.port != -1) uri.port else DEFAULT_PORT
            if (port !in 1..65535) return null
            return "https://$host:$port"
        }
    }
}
