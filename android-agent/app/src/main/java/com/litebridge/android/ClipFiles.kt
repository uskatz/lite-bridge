package com.litebridge.android

import android.content.ClipData
import android.content.ClipDescription
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.os.PersistableBundle
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import okhttp3.MediaType.Companion.toMediaTypeOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.asRequestBody
import java.io.File
import java.io.InputStream
import java.security.MessageDigest

/** A file the other side announced with CLIP_FILE_OFFER. */
data class FileOffer(
    val id: String,
    val sha256: String,
    val filename: String,
    val mimeType: String,
    val size: Long,
    val from: String,
) {
    val safeFilename: String get() = ClipFiles.safeFilename(filename, id)
    val isImage: Boolean get() = mimeType.startsWith("image/")

    companion object {
        private val UUID = Regex("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")

        fun parse(frame: org.json.JSONObject): FileOffer? {
            val offer = FileOffer(
                id = frame.optString("id"),
                sha256 = frame.optString("sha256"),
                filename = frame.optString("filename"),
                mimeType = frame.optString("mimeType", "application/octet-stream"),
                size = frame.optLong("size", -1),
                from = frame.optString("from"),
            )
            return offer.takeIf { UUID.matches(it.id) && it.sha256.isNotEmpty() && it.size in 0..ClipFiles.MAX_BYTES }
        }
    }
}

object ClipFiles {
    const val MAX_BYTES = 50L * 1024 * 1024
    private const val CACHE_TTL_MS = 24L * 60 * 60 * 1000
    private const val CACHE_MAX_BYTES = 500L * 1024 * 1024

    /** Marks clips this app wrote, so the clipboard listener does not send them straight back. */
    const val EXTRA_FROM_LITEBRIDGE = "com.litebridge.android.FROM_BRIDGE"

    /** The peer chose the name, so keep only a plain last path component. */
    fun safeFilename(name: String, id: String): String {
        val last = name.split('/', '\\', ':').last().filter { it != '\u0000' && it != '\n' && it != '\r' }.trim()
        return if (last.isEmpty() || last.startsWith(".")) "file-${id.take(8)}" else last.take(200)
    }

    fun cacheRoot(context: Context) = File(context.cacheDir, "clip_cache").apply { mkdirs() }

    fun newSlot(context: Context, id: String) = File(cacheRoot(context), id).apply { mkdirs() }

    fun sha256(file: File): String = file.inputStream().use { input ->
        val digest = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(1 shl 16)
        while (true) {
            val read = input.read(buffer)
            if (read < 0) break
            digest.update(buffer, 0, read)
        }
        digest.digest().joinToString("") { "%02x".format(it) }
    }

    /** Copies at most MAX_BYTES + 1 bytes, so the caller can tell an oversized stream apart. */
    fun copyCapped(input: InputStream, target: File): Long {
        var total = 0L
        target.outputStream().use { output ->
            val buffer = ByteArray(1 shl 16)
            while (total <= MAX_BYTES) {
                val read = input.read(buffer)
                if (read < 0) break
                output.write(buffer, 0, read)
                total += read
            }
        }
        return total
    }

    class Prepared(val file: File, val mimeType: String)

    /**
     * Copies shared content into a cache slot: one item as is, several as one zip. Returns null
     * when nothing was readable, and throws [HubFiles.TransferError] when the result passes 50 MB.
     */
    fun prepare(context: Context, uris: List<Uri>): Prepared? {
        if (uris.isEmpty()) return null
        prune(context)
        val slot = newSlot(context, java.util.UUID.randomUUID().toString())
        return runCatching { prepareInto(context, slot, uris) }
            .onFailure { slot.deleteRecursively() }
            .getOrThrow()
            .also { if (it == null) slot.deleteRecursively() }
    }

    private fun prepareInto(context: Context, slot: File, uris: List<Uri>): Prepared? {
        val resolver = context.contentResolver
        fun nameOf(uri: Uri, index: Int) = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
            ?.use { if (it.moveToFirst()) it.getString(0) else null }
            ?.let { safeFilename(it, slot.name) } ?: "file-${index + 1}"
        if (uris.size == 1) {
            val uri = uris.single()
            val target = File(slot, nameOf(uri, 0))
            val size = resolver.openInputStream(uri)?.use { copyCapped(it, target) } ?: return null
            if (size > MAX_BYTES) throw HubFiles.TransferError("File exceeds 50 MB")
            return Prepared(target, resolver.getType(uri) ?: mimeFor(target.name))
        }
        val target = File(slot, "${uris.size} files.zip")
        val used = mutableSetOf<String>()
        java.util.zip.ZipOutputStream(target.outputStream().buffered()).use { zip ->
            uris.forEachIndexed { index, uri ->
                var name = nameOf(uri, index)
                if (!used.add(name)) name = "${index + 1}-$name".also { used.add(it) }
                resolver.openInputStream(uri)?.use { input ->
                    zip.putNextEntry(java.util.zip.ZipEntry(name))
                    input.copyTo(zip)
                    zip.closeEntry()
                }
                if (target.length() > MAX_BYTES) throw HubFiles.TransferError("File exceeds 50 MB")
            }
        }
        if (target.length() > MAX_BYTES) throw HubFiles.TransferError("File exceeds 50 MB")
        return Prepared(target, "application/zip")
    }

    fun mimeFor(name: String) =
        MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase()) ?: "application/octet-stream"

    fun tagged(clip: ClipData, sensitive: Boolean = false): ClipData = clip.apply {
        description.extras = PersistableBundle().apply {
            putBoolean(EXTRA_FROM_LITEBRIDGE, true)
            if (sensitive) putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true)
        }
    }

    /** Copies a received non-image file into Download/LiteBridge so it can be opened from any file app. */
    fun saveToDownloads(context: Context, file: File, mimeType: String): Uri? {
        val values = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, file.name)
            put(MediaStore.Downloads.MIME_TYPE, mimeType)
            put(MediaStore.Downloads.RELATIVE_PATH, "Download/LiteBridge")
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val resolver = context.contentResolver
        val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: return null
        resolver.openOutputStream(uri)?.use { output -> file.inputStream().use { it.copyTo(output) } }
        resolver.update(uri, ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }, null, null)
        return uri
    }

    /** Drops slots older than 24 hours, then the oldest ones until the cache fits in 500 MB. */
    fun prune(context: Context, now: Long = System.currentTimeMillis()) {
        val slots = cacheRoot(context).listFiles().orEmpty().toMutableList()
        slots.filter { now - it.lastModified() > CACHE_TTL_MS }.forEach { it.deleteRecursively(); slots.remove(it) }
        var total = slots.sumOf { slot -> slot.walk().filter { it.isFile }.sumOf { it.length() } }
        for (slot in slots.sortedBy { it.lastModified() }) {
            if (total <= CACHE_MAX_BYTES) break
            total -= slot.walk().filter { it.isFile }.sumOf { it.length() }
            slot.deleteRecursively()
        }
    }
}

/**
 * Serves files under cacheDir/clip_cache as content://com.litebridge.android.files/<slot>/<name>, so a clip can
 * point other apps at a received file. Read-only; access comes only from per-URI grants.
 */
class ClipFileProvider : ContentProvider() {
    override fun onCreate() = true

    private fun fileFor(uri: Uri): File? {
        val root = ClipFiles.cacheRoot(context!!).canonicalFile
        val file = File(root, uri.path.orEmpty()).canonicalFile
        return file.takeIf { it.path.startsWith(root.path + File.separator) && it.isFile }
    }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor? {
        if (mode != "r") throw SecurityException("read-only")
        return ParcelFileDescriptor.open(fileFor(uri) ?: return null, ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun getType(uri: Uri) = fileFor(uri)?.let { ClipFiles.mimeFor(it.name) }

    override fun query(uri: Uri, projection: Array<out String>?, selection: String?, selectionArgs: Array<out String>?, sortOrder: String?): Cursor? {
        val file = fileFor(uri) ?: return null
        val columns = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return MatrixCursor(columns).apply {
            addRow(columns.map { if (it == OpenableColumns.SIZE) file.length() else if (it == OpenableColumns.DISPLAY_NAME) file.name else null })
        }
    }

    override fun insert(uri: Uri, values: ContentValues?) = throw UnsupportedOperationException()
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?) = throw UnsupportedOperationException()
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?) = throw UnsupportedOperationException()

    companion object {
        const val AUTHORITY = "com.litebridge.android.files"

        fun uriFor(context: Context, file: File): Uri {
            val relative = file.canonicalFile.relativeTo(ClipFiles.cacheRoot(context).canonicalFile).invariantSeparatorsPath
            return Uri.Builder().scheme("content").authority(AUTHORITY).encodedPath("/" + relative.split('/').joinToString("/") { Uri.encode(it) }).build()
        }
    }
}

/** Uploads and downloads clipboard files through the hub's /v1/files store. Blocking; call off the main thread. */
class HubFiles(private val account: HubAccount, private val client: OkHttpClient) {
    fun cancelTransfers() = client.dispatcher.cancelAll()

    class TransferError(message: String) : Exception(message)

    private fun request(id: String) =
        Request.Builder().url(account.url("v1/files/$id")).header("Authorization", "Bearer ${account.token}")

    fun upload(id: String, file: File, mimeType: String) {
        val body = file.asRequestBody(mimeType.toMediaTypeOrNull())
        client.newCall(request(id).post(body).build()).execute().use {
            if (!it.isSuccessful) throw TransferError("Upload failed (HTTP ${it.code})")
        }
    }

    /** Downloads into [target] and checks the announced size and hash. */
    fun download(offer: FileOffer, target: File) {
        client.newCall(request(offer.id).get().build()).execute().use { response ->
            if (!response.isSuccessful) throw TransferError("Download failed (HTTP ${response.code})")
            val size = ClipFiles.copyCapped(response.body!!.byteStream(), target)
            if (size > ClipFiles.MAX_BYTES) throw TransferError("File exceeds 50 MB")
        }
        if (ClipFiles.sha256(target) != offer.sha256) {
            target.delete()
            throw TransferError("File checksum mismatch")
        }
    }
}
