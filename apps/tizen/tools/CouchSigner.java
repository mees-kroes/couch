import java.io.IOException;
import java.io.OutputStream;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.stream.Stream;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

import org.tizen.common.sign.preferences.SigningProfile;
import org.tizen.common.sign.signer.TizenIncrementalSigner;

// Signs a staged Tizen web app folder with official Tizen signer classes and writes a .wgt zip.
public class CouchSigner {
    private static final String PUBLIC_DIST_PASS = "tizenpkcs12passfordsigner";
    private static final Pattern DEFAULT_URL_LINE =
        Pattern.compile("(var\\s+DEFAULT_SERVER_URL\\s*=\\s*')([^']*)(';)", Pattern.MULTILINE);
    private static final Pattern IPV4_OCTET = Pattern.compile("^(?:0|[1-9][0-9]{0,2})$");
    private static final Pattern IPV6_GROUP = Pattern.compile("^[0-9a-f]{1,4}$");
    private static final Pattern ALL_DIGITS = Pattern.compile("^[0-9]+$");
    private static final Pattern HEX_INT = Pattern.compile("^0x[0-9a-f]+$");
    private static final String[] HOME_SUFFIXES = { ".local", ".lan", ".home", ".internal", ".home.arpa" };

    private static boolean isValidHost(String host) {
        if (host == null || host.isBlank()) return false;
        for (int i = 0; i < host.length(); i++) {
            char c = host.charAt(i);
            if (Character.isWhitespace(c) || c == '\\' || c == '/' || c == '?' || c == '#' || c == '@') {
                return false;
            }
        }
        if (host.startsWith(".") || host.contains("..")) return false;
        String withoutDot = host.endsWith(".") ? host.substring(0, host.length() - 1) : host;
        return !withoutDot.isEmpty() && !withoutDot.endsWith(".");
    }

    private static Boolean parseCanonicalIpv4Home(String host) {
        String[] parts = host.split("\\.", -1);
        if (parts.length != 4) return null;
        int[] octets = new int[4];
        for (int i = 0; i < 4; i++) {
            if (!IPV4_OCTET.matcher(parts[i]).matches()) return null;
            int v = Integer.parseInt(parts[i]);
            if (v < 0 || v > 255) return null;
            octets[i] = v;
        }
        int a = octets[0];
        int b = octets[1];
        return a == 10 ||
            (a == 172 && b >= 16 && b <= 31) ||
            (a == 192 && b == 168) ||
            (a == 169 && b == 254) ||
            a == 127 ||
            (a == 100 && b >= 64 && b <= 127);
    }

    private static boolean isHomeIpv6(String inner) {
        if (inner.isEmpty()) return false;
        String[] halves = inner.split("::", -1);
        if (halves.length > 2) return false;
        String[] left = halves[0].isEmpty() ? new String[0] : halves[0].split(":", -1);
        String[] right = (halves.length == 2 && !halves[1].isEmpty()) ? halves[1].split(":", -1) : new String[0];
        if (halves.length == 1) {
            if (left.length != 8) return false;
        } else if (left.length + right.length >= 8) {
            return false;
        }
        int[] groups = new int[8];
        int idx = 0;
        for (String p : left) {
            if (!IPV6_GROUP.matcher(p).matches()) return false;
            groups[idx++] = Integer.parseInt(p, 16);
        }
        idx += 8 - left.length - right.length;
        for (String p : right) {
            if (!IPV6_GROUP.matcher(p).matches()) return false;
            groups[idx++] = Integer.parseInt(p, 16);
        }
        boolean loopback = groups[7] == 1;
        for (int i = 0; i < 7; i++) {
            if (groups[i] != 0) {
                loopback = false;
                break;
            }
        }
        if (loopback) return true;
        if ((groups[0] & 0xfe00) == 0xfc00) return true;
        return (groups[0] & 0xffc0) == 0xfe80;
    }

    static boolean isHomeHost(String rawHost) {
        if (rawHost == null) return false;
        String host = rawHost.trim().toLowerCase(Locale.US);
        if (host.isEmpty()) return false;
        for (int i = 0; i < host.length(); i++) {
            if (Character.isWhitespace(host.charAt(i))) return false;
        }
        if (host.startsWith("[")) {
            if (!host.endsWith("]")) return false;
            return isHomeIpv6(host.substring(1, host.length() - 1));
        }
        if (host.indexOf(':') != -1) {
            return isHomeIpv6(host);
        }
        Boolean v4 = parseCanonicalIpv4Home(host);
        if (v4 != null) return v4;

        String name = host.endsWith(".") ? host.substring(0, host.length() - 1) : host;
        if (name.isEmpty() || name.startsWith(".") || name.endsWith(".") || name.contains("..")) {
            return false;
        }
        if (name.indexOf('.') == -1) {
            return !ALL_DIGITS.matcher(name).matches() && !HEX_INT.matcher(name).matches();
        }
        for (String suffix : HOME_SUFFIXES) {
            if (name.length() > suffix.length() && name.endsWith(suffix)) {
                return true;
            }
        }
        return false;
    }

    static String normalizeDefaultServer(String raw) {
        if (raw == null) return "";
        String trimmed = raw.trim();
        if (trimmed.isEmpty()) return "";
        for (int i = 0; i < trimmed.length(); i++) {
            if (Character.isWhitespace(trimmed.charAt(i))) {
                throw new IllegalArgumentException("COUCH_DEFAULT_SERVER must not contain whitespace.");
            }
        }
        if (!trimmed.regionMatches(true, 0, "https://", 0, 8) &&
            !trimmed.regionMatches(true, 0, "http://", 0, 7)) {
            throw new IllegalArgumentException(
                "COUCH_DEFAULT_SERVER must start with https:// (or http:// for a home address), got: " + trimmed);
        }
        URI uri;
        try {
            uri = new URI(trimmed);
        } catch (Exception e) {
            throw new IllegalArgumentException("COUCH_DEFAULT_SERVER is not a valid address: " + trimmed, e);
        }
        String scheme = uri.getScheme() == null ? "" : uri.getScheme().toLowerCase(Locale.US);
        if (!"https".equals(scheme) && !"http".equals(scheme)) {
            throw new IllegalArgumentException(
                "COUCH_DEFAULT_SERVER must start with https:// (or http:// for a home address), got: " + trimmed);
        }
        String host = uri.getHost();
        if (!isValidHost(host)) {
            throw new IllegalArgumentException("COUCH_DEFAULT_SERVER has an invalid host: " + trimmed);
        }
        int port = uri.getPort();
        if (port != -1 && (port < 1 || port > 65535)) {
            throw new IllegalArgumentException("COUCH_DEFAULT_SERVER has an invalid port: " + trimmed);
        }
        if (uri.getUserInfo() != null || uri.getQuery() != null || uri.getFragment() != null) {
            throw new IllegalArgumentException(
                "COUCH_DEFAULT_SERVER must not include credentials, query parameters, or fragments.");
        }
        if ("http".equals(scheme) && !isHomeHost(host)) {
            throw new IllegalArgumentException(
                "COUCH_DEFAULT_SERVER cannot use plain http:// for a public address (use https://): " + trimmed);
        }
        int end = trimmed.length();
        while (end > 0 && trimmed.charAt(end - 1) == '/') {
            end--;
        }
        return trimmed.substring(0, end);
    }

    private static String escapeJsSingleQuoted(String s) {
        StringBuilder out = new StringBuilder(s.length());
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '\\') out.append("\\\\");
            else if (c == '\'') out.append("\\'");
            else if (c == '\n') out.append("\\n");
            else if (c == '\r') out.append("\\r");
            else out.append(c);
        }
        return out.toString();
    }

    private static void applyServerOverride(Path stageDir) throws IOException {
        String setFlag = System.getenv("COUCH_DEFAULT_SERVER_SET");
        if (!"1".equals(setFlag)) {
            return;
        }
        String override = normalizeDefaultServer(System.getenv("COUCH_DEFAULT_SERVER"));
        Path loaderPath = stageDir.resolve("loader.js");
        String src = Files.readString(loaderPath, StandardCharsets.UTF_8);
        Matcher m = DEFAULT_URL_LINE.matcher(src);
        if (!m.find()) {
            throw new IllegalStateException("DEFAULT_SERVER_URL declaration not found in loader.js");
        }
        String replacement = Matcher.quoteReplacement(m.group(1) + escapeJsSingleQuoted(override) + m.group(3));
        String updated = m.replaceFirst(replacement);
        Files.writeString(loaderPath, updated, StandardCharsets.UTF_8);
    }

    private static void zipDirectory(Path rootDir, Path outWgt) throws IOException {
        List<Path> files = new ArrayList<>();
        try (Stream<Path> walk = Files.walk(rootDir)) {
            walk.filter(Files::isRegularFile).forEach(p -> {
                String name = p.getFileName().toString();
                if (!name.startsWith(".")) {
                    files.add(p);
                }
            });
        }
        Collections.sort(files);

        Path tmpZip = outWgt.getParent().resolve("." + outWgt.getFileName().toString() + ".tmp");
        try (OutputStream fos = Files.newOutputStream(tmpZip);
             ZipOutputStream zos = new ZipOutputStream(fos)) {
            for (Path file : files) {
                String rel = rootDir.relativize(file).toString().replace('\\', '/');
                ZipEntry entry = new ZipEntry(rel);
                zos.putNextEntry(entry);
                Files.copy(file, zos);
                zos.closeEntry();
            }
        }
        Files.move(tmpZip, outWgt, StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
    }

    public static void main(String[] args) throws Exception {
        if (args.length != 7) {
            System.err.println(
                "Usage: CouchSigner <stageDir> <authorP12> <authorPassFile> <authorCa> <distP12> <distCa> <outWgt>");
            System.exit(2);
        }

        Path stageDir = Paths.get(args[0]).toAbsolutePath().normalize();
        String authorP12 = args[1];
        Path authorPassFile = Paths.get(args[2]);
        String authorCa = args[3];
        String distP12 = args[4];
        String distCa = args[5];
        Path outWgt = Paths.get(args[6]).toAbsolutePath().normalize();

        // Read password from file so it never appears on argv or in logs.
        String authorPass = Files.readString(authorPassFile, StandardCharsets.UTF_8)
            .replace("\r", "")
            .replace("\n", "");
        if (authorPass.isEmpty()) {
            throw new IllegalStateException("Author certificate password file is empty");
        }

        applyServerOverride(stageDir);

        SigningProfile profile = new SigningProfile("couch");
        profile.createProfileItem(0, authorP12, authorPass, authorCa, null);
        profile.createProfileItem(1, distP12, PUBLIC_DIST_PASS, distCa, null);

        TizenIncrementalSigner signer = new TizenIncrementalSigner(profile, stageDir.toString());
        signer.sign(false);

        // Remove any hidden metadata left by the signer before zipping.
        Path manifestTmp = stageDir.resolve(".manifest.tmp");
        Files.deleteIfExists(manifestTmp);

        if (!Files.exists(stageDir.resolve("author-signature.xml")) ||
            !Files.exists(stageDir.resolve("signature1.xml"))) {
            throw new IllegalStateException("Signing did not produce both signature XML files");
        }

        zipDirectory(stageDir, outWgt);
    }
}
