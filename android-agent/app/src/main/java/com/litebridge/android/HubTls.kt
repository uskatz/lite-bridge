package com.litebridge.android

import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import java.io.IOException
import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.X509TrustManager

/**
 * The hub has a self-signed certificate. Clients trust exactly that certificate, named by the
 * SHA-256 of its DER bytes and recorded at enrollment (trust on first use).
 */
object HubTls {
    const val PROTOCOL = 2

    class WrongCertificate : CertificateException("Hub certificate has changed since registration")

    /** Accepts only [pinned]; with no pin it accepts any certificate and records it in [seen]. */
    private class PinningTrustManager(private val pinned: String?) : X509TrustManager {
        @Volatile var seen: String? = null

        override fun checkServerTrusted(chain: Array<out X509Certificate>, authType: String) {
            val fingerprint = fingerprint(chain.firstOrNull() ?: throw CertificateException("Missing certificate"))
            seen = fingerprint
            if (pinned != null && pinned != fingerprint) throw WrongCertificate()
        }

        override fun checkClientTrusted(chain: Array<out X509Certificate>, authType: String) = throw CertificateException()
        override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
    }

    fun fingerprint(certificate: X509Certificate): String =
        MessageDigest.getInstance("SHA-256").digest(certificate.encoded).joinToString("") { "%02x".format(it) }

    private fun builder(trust: X509TrustManager): OkHttpClient.Builder {
        val context = SSLContext.getInstance("TLS").apply { init(null, arrayOf(trust), null) }
        // The certificate names "LiteBridge hub", not the address; the pin is what identifies the hub.
        return OkHttpClient.Builder()
            .sslSocketFactory(context.socketFactory, trust)
            .hostnameVerifier { _, _ -> true }
            .connectTimeout(10, TimeUnit.SECONDS)
    }

    /** One client per account, shared by the WebSocket and file transfers. [HubLink] sets the ping interval. */
    fun client(account: HubAccount): OkHttpClient = builder(PinningTrustManager(account.fingerprint))
        .readTimeout(60, TimeUnit.SECONDS)
        .writeTimeout(60, TimeUnit.SECONDS)
        .build()

    class EnrollException(message: String) : IOException(message)

    /** Asks the hub for a device token. Blocking; call off the main thread. */
    fun enroll(address: String, label: String): HubAccount {
        val base = Prefs.hubBase(address) ?: throw EnrollException("Invalid hub address. Try 100.101.102.103 or hub.tailnet.ts.net.")
        val trust = PinningTrustManager(null)
        val client = builder(trust).readTimeout(75, TimeUnit.SECONDS).retryOnConnectionFailure(false).build()
        val body = JSONObject().put("label", label).put("platform", "android").toString().toRequestBody("application/json".toMediaType())
        val request = Request.Builder().url("$base/v1/enroll").post(body).build()
        val response = try {
            client.newCall(request).execute()
        } catch (e: IOException) {
            throw EnrollException("Cannot reach the hub. Check Tailscale on both devices, the address and the host firewall.\n${e.message}")
        }
        val reply = response.use {
            when (it.code) {
                200 -> JSONObject(it.body!!.string())
                403 -> throw EnrollException("Not approved. Connect again and approve on the Windows PC or Mac running the hub.")
                409 -> throw EnrollException("Another device is waiting for approval. Finish that request first.")
                404 -> throw EnrollException("Update the hub to continue.")
                else -> throw EnrollException("Registration denied (HTTP ${it.code}).")
            }
        }
        val protocol = reply.optInt("protocol")
        if (protocol != PROTOCOL) throw EnrollException("Hub protocol $protocol differs from app protocol $PROTOCOL. Update both.")
        return HubAccount(base, trust.seen ?: throw EnrollException("No TLS certificate received"), reply.getString("deviceId"), reply.getString("token"))
    }
}
