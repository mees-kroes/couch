import java.net.URI
import java.util.Locale

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val javaKeywords = setOf(
    "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class",
    "const", "continue", "default", "do", "double", "else", "enum", "extends", "final",
    "finally", "float", "for", "goto", "if", "implements", "import", "instanceof", "int",
    "interface", "long", "native", "new", "package", "private", "protected", "public",
    "return", "short", "static", "strictfp", "super", "switch", "synchronized", "this",
    "throw", "throws", "transient", "try", "void", "volatile", "while", "true", "false", "null",
)

val appIdPattern = Regex("^[a-zA-Z][a-zA-Z0-9_]*(\\.[a-zA-Z][a-zA-Z0-9_]*)+$")
val envAppId = System.getenv("COUCH_APP_ID")?.trim()?.takeIf { it.isNotEmpty() }
val resolvedAppId = if (envAppId != null) {
    require(appIdPattern.matches(envAppId) && envAppId.split('.').none { it in javaKeywords }) {
        "COUCH_APP_ID must be a valid Java package name with at least two dot-separated segments (got '$envAppId')."
    }
    envAppId
} else {
    "org.couch.shell"
}

fun isHomeHost(rawHost: String?): Boolean {
    val host = rawHost?.trim()?.lowercase(Locale.US).orEmpty()
    if (host.isEmpty() || host.any { it.isWhitespace() }) return false
    if (host.startsWith('[') || host.contains(':')) {
        val inner = if (host.startsWith('[')) {
            if (!host.endsWith(']')) return false
            host.substring(1, host.length - 1)
        } else {
            host
        }
        if (inner.isEmpty()) return false
        val halves = inner.split("::")
        if (halves.size > 2) return false
        val left = if (halves[0].isEmpty()) emptyList() else halves[0].split(':')
        val right = if (halves.size == 2 && halves[1].isNotEmpty()) halves[1].split(':') else emptyList()
        if (if (halves.size == 1) left.size != 8 else left.size + right.size >= 8) return false
        val groups = IntArray(8)
        val hexGroup = Regex("^[0-9a-f]{1,4}$")
        var idx = 0
        for (p in left) {
            if (!hexGroup.matches(p)) return false
            groups[idx++] = p.toInt(16)
        }
        idx += 8 - left.size - right.size
        for (p in right) {
            if (!hexGroup.matches(p)) return false
            groups[idx++] = p.toInt(16)
        }
        val loopback = (0..6).all { groups[it] == 0 } && groups[7] == 1
        return loopback || (groups[0] and 0xfe00) == 0xfc00 || (groups[0] and 0xffc0) == 0xfe80
    }
    val parts = host.split('.')
    if (parts.size == 4) {
        val octet = Regex("^(?:0|[1-9][0-9]{0,2})$")
        if (parts.all { octet.matches(it) }) {
            val nums = parts.mapNotNull { it.toIntOrNull() }
            if (nums.size == 4 && nums.all { it in 0..255 }) {
                val a = nums[0]
                val b = nums[1]
                return a == 10 || (a == 172 && b in 16..31) || (a == 192 && b == 168) ||
                    (a == 169 && b == 254) || a == 127 || (a == 100 && b in 64..127)
            }
        }
    }
    val name = if (host.endsWith('.')) host.dropLast(1) else host
    if (name.isEmpty() || name.startsWith('.') || name.endsWith('.') || name.contains("..")) return false
    if (!name.contains('.')) {
        return !Regex("^[0-9]+$").matches(name) && !Regex("^0x[0-9a-f]+$").matches(name)
    }
    return listOf(".local", ".lan", ".home", ".internal", ".home.arpa").any {
        name.length > it.length && name.endsWith(it)
    }
}

val envDefaultServer = System.getenv("COUCH_DEFAULT_SERVER")?.trim()?.takeIf { it.isNotEmpty() }
val resolvedDefaultServer = if (envDefaultServer != null) {
    require(!envDefaultServer.any { it.isWhitespace() }) {
        "COUCH_DEFAULT_SERVER must not contain whitespace."
    }
    val uri = try {
        URI(envDefaultServer)
    } catch (e: Exception) {
        throw IllegalArgumentException("COUCH_DEFAULT_SERVER is not a valid URI: '$envDefaultServer'", e)
    }
    val scheme = uri.scheme?.lowercase(Locale.US)
    val host = uri.host
    require(scheme == "https" || scheme == "http") {
        "COUCH_DEFAULT_SERVER must start with https:// (or http:// for a home address), got '$envDefaultServer'."
    }
    val hostWithoutTrailingDot = host?.let { if (it.endsWith('.')) it.dropLast(1) else it }
    require(!hostWithoutTrailingDot.isNullOrBlank() && !host.startsWith('.') && !host.contains("..") && !hostWithoutTrailingDot.endsWith('.')) {
        "COUCH_DEFAULT_SERVER has an invalid host (got '$envDefaultServer')."
    }
    require(uri.port == -1 || uri.port in 1..65535) {
        "COUCH_DEFAULT_SERVER has an invalid port (got '$envDefaultServer')."
    }
    require(scheme == "https" || isHomeHost(host)) {
        "COUCH_DEFAULT_SERVER cannot use plain http:// for a public address (got '$envDefaultServer')."
    }
    require(uri.userInfo == null && uri.query == null && uri.fragment == null) {
        "COUCH_DEFAULT_SERVER must not include credentials, query parameters, or fragments."
    }
    envDefaultServer.trimEnd('/')
} else {
    ""
}
val escapedDefaultServer = resolvedDefaultServer.replace("\\", "\\\\").replace("\"", "\\\"")

val envVersionCode = System.getenv("COUCH_VERSION_CODE")?.trim()?.takeIf { it.isNotEmpty() }
val parsedVersionCode = envVersionCode?.toIntOrNull()?.also {
    require(it > 0) { "COUCH_VERSION_CODE must be a positive integer." }
} ?: 1

val resolvedVersionName = System.getenv("COUCH_VERSION_NAME")?.trim()?.takeIf { it.isNotEmpty() }
    ?: if (envVersionCode != null) "0.$parsedVersionCode" else "0.1.0"

val envKeystore = System.getenv("COUCH_KEYSTORE")?.trim()?.takeIf { it.isNotEmpty() }
val envKeystorePassword = System.getenv("COUCH_KEYSTORE_PASSWORD")?.takeIf { it.isNotEmpty() }
val envKeyAlias = System.getenv("COUCH_KEY_ALIAS")?.trim()?.takeIf { it.isNotEmpty() }
val envKeyPassword = System.getenv("COUCH_KEY_PASSWORD")?.takeIf { it.isNotEmpty() } ?: envKeystorePassword
val hasReleaseSigning = envKeystore != null && envKeystorePassword != null && envKeyAlias != null

android {
    namespace = "org.couch.shell"
    compileSdk = 35
    buildToolsVersion = "35.0.0"

    buildFeatures {
        buildConfig = true
    }

    defaultConfig {
        applicationId = resolvedAppId
        minSdk = 24
        targetSdk = 35
        versionCode = parsedVersionCode
        versionName = resolvedVersionName
        buildConfigField("String", "DEFAULT_SERVER", "\"$escapedDefaultServer\"")
    }

    if (hasReleaseSigning) {
        signingConfigs {
            create("release") {
                storeFile = file(envKeystore!!)
                storePassword = envKeystorePassword
                keyAlias = envKeyAlias
                keyPassword = envKeyPassword
                enableV1Signing = true
                enableV2Signing = true
            }
        }
    }

    buildTypes {
        debug {
            isDebuggable = true
            isMinifyEnabled = false
        }
        release {
            isDebuggable = false
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android.txt"),
                "proguard-rules.pro"
            )
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    lint {
        checkReleaseBuilds = false
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("androidx.webkit:webkit:1.12.1")
    implementation("androidx.media3:media3-exoplayer:1.5.1")
    implementation("androidx.media3:media3-exoplayer-hls:1.5.1")
    implementation("androidx.media3:media3-exoplayer-dash:1.5.1")
    implementation("androidx.media3:media3-ui:1.5.1")
}
