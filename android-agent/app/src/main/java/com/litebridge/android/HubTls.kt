package com.litebridge.android

import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Call
import okhttp3.EventListener
import okhttp3.Handshake
import java.net.InetSocketAddress
import java.net.Proxy
import java.net.URI
import okhttp3.Protocol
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

    private class HostCheck : EventListener() {
        @Volatile var stage = "Preparing network connection"
        override fun dnsStart(call: Call, domainName: String) { stage = "Looking up host" }
        override fun connectStart(call: Call, inetSocketAddress: InetSocketAddress, proxy: Proxy) {
            stage = "Opening TCP port ${inetSocketAddress.port} (${proxy.type()})"
        }
        override fun secureConnectStart(call: Call) { stage = "TLS handshake" }
        override fun secureConnectEnd(call: Call, handshake: Handshake?) { stage = "Sending health request" }
        override fun requestHeadersEnd(call: Call, request: Request) { stage = "Waiting for host response" }
        override fun responseBodyStart(call: Call) { stage = "Reading host response" }
    }

    private fun builder(base: String, trust: X509TrustManager): OkHttpClient.Builder {
        val context = SSLContext.getInstance("TLS").apply { init(null, arrayOf(trust), null) }
        // The certificate names "LiteBridge hub", not the address; the pin is what identifies the hub.
        return OkHttpClient.Builder()
            .apply {
                // Route Tailscale IPv4 literals through Android's normal VPN routes, without an HTTP proxy.
                val parts = URI(base).host.split('.').map { it.toIntOrNull() ?: -1 }
                if (parts.size == 4 && parts[0] == 100 && parts[1] in 64..127 &&
                    parts[2] in 0..255 && parts[3] in 0..255) {
                    proxy(Proxy.NO_PROXY)
                }
            }
            .sslSocketFactory(context.socketFactory, trust)
            .hostnameVerifier { _, _ -> true }
            // Use the same HTTP transport for enrollment and the WebSocket upgrade.
            .protocols(listOf(Protocol.HTTP_1_1))
            .connectTimeout(10, TimeUnit.SECONDS)
    }

    /** One client per account, shared by the WebSocket and file transfers. [HubLink] sets the ping interval. */
    fun client(account: HubAccount): OkHttpClient = builder(account.base, PinningTrustManager(account.fingerprint))
        .readTimeout(60, TimeUnit.SECONDS)
        .writeTimeout(60, TimeUnit.SECONDS)
        .build()

    class EnrollException(message: String) : IOException(message)

    internal fun connectionError(stage: String, failure: IOException): String {
        val causes = generateSequence<Throwable>(failure) { it.cause }.take(8).toList()
        val reason = when {
            causes.any { it is WrongCertificate } -> "The host certificate changed. Verify the host before retrying."
            causes.any { it is javax.net.ssl.SSLException } -> "Secure connection failed."
            causes.any { it is java.net.UnknownHostException } -> "Name lookup failed. Try the host’s Tailscale IP."
            causes.any { it is java.net.NoRouteToHostException } -> "No network route to the host."
            causes.any { it is java.net.SocketTimeoutException || it is java.io.InterruptedIOException } -> "The host took too long to respond."
            causes.any { it is java.net.ConnectException } -> "Could not open a connection to the host port."
            else -> "Network request failed."
        }
        val root = causes.last()
        val detail = root.message.orEmpty().lineSequence().firstOrNull().orEmpty().take(180)
        return "$stage — $reason\n${root.javaClass.simpleName} $detail".trim()
    }

    /** Asks the hub for a device token. Blocking; call off the main thread. */
    fun enroll(address: String, label: String, reached: () -> Unit = {}): HubAccount {
        val base = Prefs.hubBase(address) ?: throw EnrollException("Enter the address shown in LiteBridge on your host. The port is optional.")
        val probe = PinningTrustManager(null)
        val progress = HostCheck()
        val check = builder(base, probe).eventListener(progress).followRedirects(false)
            .connectTimeout(15, TimeUnit.SECONDS).callTimeout(30, TimeUnit.SECONDS).build()
        try {
            check.newCall(Request.Builder().url("$base/health").build()).execute().use { response ->
                val payload = response.peekBody(4096).string()
                val protocol = runCatching { JSONObject(payload).optInt("protocol") }.getOrNull()
                if (!response.isSuccessful || protocol != PROTOCOL) {
                    throw EnrollException("This address did not return a compatible LiteBridge hub. Check the address and port.")
                }
            }
        } catch (e: EnrollException) {
            throw e
        } catch (e: IOException) {
            throw EnrollException(connectionError(progress.stage, e))
        }
        val pin = probe.seen ?: throw EnrollException("Could not verify the host certificate.")
        val trust = PinningTrustManager(pin)
        val client = builder(base, trust).followRedirects(false).readTimeout(75, TimeUnit.SECONDS).retryOnConnectionFailure(false).build()
        reached()
        val body = JSONObject().put("label", label).put("platform", "android").toString().toRequestBody("application/json".toMediaType())
        val request = Request.Builder().url("$base/v1/enroll").post(body).build()
        val response = try {
            client.newCall(request).execute()
        } catch (e: IOException) {
            throw EnrollException(connectionError("Device approval", e))
        }
        val reply = response.use {
            when (it.code) {
                200 -> JSONObject(it.body!!.string())
                403 -> throw EnrollException("Not approved. Connect again and approve on your host device.")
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
