package org.couch.shell

import android.content.Context
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.content.pm.PackageInfoCompat
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.net.URI
import java.security.MessageDigest
import java.util.Locale

data class UpdateManifest(
    val versionCode: Long,
    val versionName: String,
    val file: String,
    val size: Long,
    val sha256: String,
)

/**
 * Pure verification checks for self-updates from the owner's Couch server:
 * - Same-origin & https-only (http allowed only when the configured server itself is http)
 * - Exact file size and SHA-256 digest
 * - PackageManager check: exact package name, strictly higher versionCode, and exact same signing certificate
 */
object UpdateVerifier {

    const val MAX_APK_BYTES = 256L * 1024L * 1024L
    private val SAFE_APK_FILE = Regex("^[a-zA-Z0-9._-]+\\.apk$")
    private val HEX_64 = Regex("^[0-9a-fA-F]{64}$")

    fun parseManifest(jsonText: String): UpdateManifest? {
        return try {
            val obj = JSONObject(jsonText)
            val versionCode = obj.optLong("version_code", -1L)
            val versionName = obj.optString("version_name", "").trim()
            val file = obj.optString("file", "").trim()
            val size = obj.optLong("size", -1L)
            val sha256 = obj.optString("sha256", "").trim().lowercase(Locale.US)

            if (versionCode <= 0L) return null
            if (file.isEmpty() || file.contains("..") || !SAFE_APK_FILE.matches(file)) return null
            if (size !in 1L..MAX_APK_BYTES) return null
            if (!HEX_64.matches(sha256)) return null

            UpdateManifest(
                versionCode = versionCode,
                versionName = versionName.ifEmpty { versionCode.toString() },
                file = file,
                size = size,
                sha256 = sha256,
            )
        } catch (_: Exception) {
            null
        }
    }

    /**
     * Only allows fetching update metadata/APKs from the configured Couch server's own origin.
     * Enforces https unless the owner explicitly configured an http:// server; never downgrades https -> http.
     */
    fun isAllowedUpdateUrl(serverBaseUrl: String, candidateUrl: String): Boolean {
        return try {
            val base = URI(serverBaseUrl.trim())
            val target = URI(candidateUrl.trim())
            val baseScheme = base.scheme?.lowercase(Locale.US) ?: return false
            val targetScheme = target.scheme?.lowercase(Locale.US) ?: return false
            if (baseScheme != "https" && baseScheme != "http") return false
            if (targetScheme != "https" && targetScheme != "http") return false
            // Never downgrade an https server to plain http; plain http allowed only when server itself is http.
            if (baseScheme == "https" && targetScheme != "https") return false
            if (baseScheme != targetScheme) return false

            val baseHost = base.host?.lowercase(Locale.US) ?: return false
            val targetHost = target.host?.lowercase(Locale.US) ?: return false
            if (baseHost != targetHost) return false

            effectivePort(baseScheme, base.port) == effectivePort(targetScheme, target.port)
        } catch (_: Exception) {
            false
        }
    }

    private fun effectivePort(scheme: String, port: Int): Int =
        if (port > 0) port else if (scheme == "https") 443 else 80

    fun verifyFileSizeAndSha256(file: File, expectedSize: Long, expectedSha256: String): Boolean {
        if (!file.isFile || file.length() != expectedSize) return false
        if (!HEX_64.matches(expectedSha256)) return false
        val actual = computeFileSha256(file) ?: return false
        return actual.equals(expectedSha256, ignoreCase = true)
    }

    fun computeFileSha256(file: File): String? {
        return try {
            val digest = MessageDigest.getInstance("SHA-256")
            FileInputStream(file).use { input ->
                val buf = ByteArray(16 * 1024)
                while (true) {
                    val n = input.read(buf)
                    if (n <= 0) break
                    digest.update(buf, 0, n)
                }
            }
            toHex(digest.digest())
        } catch (_: Exception) {
            null
        }
    }

    fun sha256Hex(bytes: ByteArray): String =
        toHex(MessageDigest.getInstance("SHA-256").digest(bytes))

    private fun toHex(bytes: ByteArray): String {
        val sb = StringBuilder(bytes.size * 2)
        for (b in bytes) {
            sb.append(String.format(Locale.US, "%02x", b))
        }
        return sb.toString()
    }

    fun verifySignerDigests(installedDigests: Set<String>, candidateDigests: Set<String>): Boolean {
        if (installedDigests.isEmpty() || candidateDigests.isEmpty()) return false
        return installedDigests == candidateDigests
    }

    fun verifyPackageMetadata(
        expectedPackage: String,
        installedVersionCode: Long,
        expectedManifestVersionCode: Long,
        installedSigners: Set<String>,
        candidatePackage: String?,
        candidateVersionCode: Long,
        candidateSigners: Set<String>,
    ): Boolean {
        if (candidatePackage != expectedPackage) return false
        if (candidateVersionCode <= installedVersionCode) return false
        if (candidateVersionCode != expectedManifestVersionCode) return false
        return verifySignerDigests(installedSigners, candidateSigners)
    }

    @Suppress("DEPRECATION")
    fun signingCertDigests(info: PackageInfo?): Set<String> {
        if (info == null) return emptySet()
        val out = LinkedHashSet<String>()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val signingInfo = info.signingInfo ?: return emptySet()
            val sigs = if (signingInfo.hasMultipleSigners()) {
                signingInfo.apkContentsSigners
            } else {
                signingInfo.signingCertificateHistory
            }
            if (sigs != null) {
                for (sig in sigs) {
                    out.add(sha256Hex(sig.toByteArray()))
                }
            }
        } else {
            val sigs = info.signatures
            if (sigs != null) {
                for (sig in sigs) {
                    out.add(sha256Hex(sig.toByteArray()))
                }
            }
        }
        return out
    }

    @Suppress("DEPRECATION")
    fun verifyApkWithPackageManager(
        context: Context,
        apkFile: File,
        manifest: UpdateManifest,
    ): Boolean {
        if (!apkFile.isFile) return false
        val pm = context.packageManager
        val flags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            PackageManager.GET_SIGNING_CERTIFICATES
        } else {
            PackageManager.GET_SIGNATURES
        }

        val installedInfo = try {
            pm.getPackageInfo(context.packageName, flags)
        } catch (_: Exception) {
            return false
        }
        val archiveInfo = try {
            pm.getPackageArchiveInfo(apkFile.absolutePath, flags)
        } catch (_: Exception) {
            return false
        } ?: return false

        val installedVersion = PackageInfoCompat.getLongVersionCode(installedInfo)
        val candidateVersion = PackageInfoCompat.getLongVersionCode(archiveInfo)
        val installedSigners = signingCertDigests(installedInfo)
        val candidateSigners = signingCertDigests(archiveInfo)

        return verifyPackageMetadata(
            expectedPackage = context.packageName,
            installedVersionCode = installedVersion,
            expectedManifestVersionCode = manifest.versionCode,
            installedSigners = installedSigners,
            candidatePackage = archiveInfo.packageName,
            candidateVersionCode = candidateVersion,
            candidateSigners = candidateSigners,
        )
    }
}
