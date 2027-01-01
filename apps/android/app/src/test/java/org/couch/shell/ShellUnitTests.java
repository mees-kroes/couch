package org.couch.shell;

import android.webkit.JavascriptInterface;
import com.android.apksig.ApkVerifier;
import java.io.BufferedReader;
import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.cert.X509Certificate;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import kotlin.Pair;

/**
 * Plain JVM unit tests (executed offline inside the pinned Android Docker image, no emulator).
 *
 * Covers:
 * 1. Build & startup settings (COUCH_APP_ID package validation, COUCH_DEFAULT_SERVER validation & startup flow)
 * 2. Update policy (6h cadence, 15m x 4 transient retries -> daily, first-start permission prompt & weekly gating,
 *    Android 12+ quiet install, STATUS_PENDING_USER_ACTION fallback, quiet retry on next version, pre-12 prompt)
 * 3. WebView version parsing & `/t56/` fallback (one probe per start)
 * 4. UpdateVerifier against real signed APKs when paths are passed via CLI args
 */
public class ShellUnitTests {

    private static int passed = 0;

    private static void check(String name, boolean condition) {
        if (!condition) {
            throw new AssertionError("FAIL: " + name);
        }
        passed++;
        System.out.println("PASS: " + name);
    }

    private static void testSettingsAndAddresses() {
        // Package name validation (COUCH_APP_ID)
        check("valid default package org.couch.shell", ShellConfig.INSTANCE.isValidPackageName("org.couch.shell"));
        check("valid custom package net.example.couch", ShellConfig.INSTANCE.isValidPackageName("net.example.couch"));
        check("valid package with underscore/digits", ShellConfig.INSTANCE.isValidPackageName("com.my_home.couch2"));
        check("reject single-segment package", !ShellConfig.INSTANCE.isValidPackageName("couch"));
        check("reject leading digit segment", !ShellConfig.INSTANCE.isValidPackageName("net.1example.couch"));
        check("reject Java keyword segment", !ShellConfig.INSTANCE.isValidPackageName("net.class.couch"));
        check("reject hyphen in package", !ShellConfig.INSTANCE.isValidPackageName("net.example.couch-tv"));
        check("reject empty package", !ShellConfig.INSTANCE.isValidPackageName(""));

        // Default server validation (COUCH_DEFAULT_SERVER)
        check("valid https default server trims slash",
            "https://couch.example.net".equals(ShellConfig.INSTANCE.normalizeDefaultServer("https://couch.example.net/")));
        check("valid https default server with port",
            "https://couch.example.net:8443".equals(ShellConfig.INSTANCE.normalizeDefaultServer("https://couch.example.net:8443")));
        check("reject plain http default server",
            ShellConfig.INSTANCE.normalizeDefaultServer("http://couch.example.net") == null);
        check("reject bare domain default server",
            ShellConfig.INSTANCE.normalizeDefaultServer("couch.example.net") == null);
        check("reject bare home address as default server",
            ShellConfig.INSTANCE.normalizeDefaultServer("couch.local") == null
                && ShellConfig.INSTANCE.normalizeDefaultServer("192.168.1.5") == null);
        check("accept http default server for home addresses",
            "http://192.168.1.5:8080".equals(ShellConfig.INSTANCE.normalizeDefaultServer("http://192.168.1.5:8080/"))
                && "http://10.0.0.2".equals(ShellConfig.INSTANCE.normalizeDefaultServer("http://10.0.0.2"))
                && "http://[::1]:8080".equals(ShellConfig.INSTANCE.normalizeDefaultServer("http://[::1]:8080"))
                && "http://couch:8080".equals(ShellConfig.INSTANCE.normalizeDefaultServer("http://couch:8080"))
                && "http://couch.local".equals(ShellConfig.INSTANCE.normalizeDefaultServer("http://couch.local"))
                && "http://COUCH.HOME.ARPA.".equals(ShellConfig.INSTANCE.normalizeDefaultServer("http://COUCH.HOME.ARPA.")));
        check("reject http default server for public IPs, look-alikes, and odd numeric shapes",
            ShellConfig.INSTANCE.normalizeDefaultServer("http://1.2.3.4") == null
                && ShellConfig.INSTANCE.normalizeDefaultServer("http://172.32.0.1") == null
                && ShellConfig.INSTANCE.normalizeDefaultServer("http://100.128.0.1") == null
                && ShellConfig.INSTANCE.normalizeDefaultServer("http://10.example.org") == null
                && ShellConfig.INSTANCE.normalizeDefaultServer("http://192.168.1.1.example.org") == null
                && ShellConfig.INSTANCE.normalizeDefaultServer("http://localhost.example.org") == null
                && ShellConfig.INSTANCE.normalizeDefaultServer("http://0x0a000001") == null
                && ShellConfig.INSTANCE.normalizeDefaultServer("http://167772161") == null
                && ShellConfig.INSTANCE.normalizeDefaultServer("http://010.0.0.1") == null);
        check("reject default server with query",
            ShellConfig.INSTANCE.normalizeDefaultServer("https://couch.example.net?x=1") == null);
        check("reject default server with credentials",
            ShellConfig.INSTANCE.normalizeDefaultServer("https://u:p@couch.example.net") == null);
        check("reject blank default server",
            ShellConfig.INSTANCE.normalizeDefaultServer("   ") == null);

        // Startup flow
        StartupDecision d1 = ShellConfig.INSTANCE.resolveStartup(null, "");
        check("no saved & no default -> ASK_SETUP", d1.getMode() == StartupMode.ASK_SETUP && d1.getServerUrl() == null);

        StartupDecision d2 = ShellConfig.INSTANCE.resolveStartup(null, "https://couch.example.net/");
        check("no saved & valid default -> OPEN_DEFAULT_UNSAVED",
            d2.getMode() == StartupMode.OPEN_DEFAULT_UNSAVED && "https://couch.example.net".equals(d2.getServerUrl()));

        StartupDecision d3 = ShellConfig.INSTANCE.resolveStartup("https://saved.example.org", "https://couch.example.net");
        check("saved overrides default -> OPEN_SAVED",
            d3.getMode() == StartupMode.OPEN_SAVED && "https://saved.example.org".equals(d3.getServerUrl()));

        check("setup pre-fills default when unreachable and unsaved",
            "https://couch.example.net".equals(ShellConfig.INSTANCE.setupInitialText(null, null, "https://couch.example.net")));
        check("setup pre-fills empty when no default and no saved",
            "".equals(ShellConfig.INSTANCE.setupInitialText(null, null, "")));

        // User-entered bare domain & scheme safety: never downgrade public names to http
        List<String> barePublic = ShellConfig.INSTANCE.parseAddressCandidates("couch.example.org");
        check("bare public domain probes https only",
            barePublic != null && barePublic.size() == 1 &&
                "https://couch.example.org".equals(barePublic.get(0)));
        String[] publicBare = {
            "couch.example.org:8443", "1.2.3.4", "172.15.255.255", "172.32.0.1", "192.169.0.1",
            "100.63.255.255", "100.128.0.1", "10.example.org", "192.168.1.1.example.org",
            "localhost.example.org", "couch.local.example.org", "[2001:db8::1]", "[fe7f::1]",
            "[fec0::1]", "[fbff::1]", "[fe00::1]", "[::]",
            "0x0a000001", "0X0A000001", "167772161", "010.0.0.1", "012.0.0.1", "0177.0.0.1"
        };
        for (String addr : publicBare) {
            List<String> got = ShellConfig.INSTANCE.parseAddressCandidates(addr);
            check("public or odd-shape bare address gets https only: " + addr,
                got != null && got.size() == 1 && ("https://" + addr).equals(got.get(0)));
        }
        check("shorthand numeric IPv4 shapes are not home and never get http fallback",
            !ShellConfig.INSTANCE.isHomeHost("10.1")
                && !ShellConfig.INSTANCE.isHomeHost("127.1")
                && ShellConfig.INSTANCE.parseAddressCandidates("10.1") == null
                && ShellConfig.INSTANCE.parseAddressCandidates("127.1") == null);
        String[] homeBare = {
            "10.0.0.1", "10.255.255.254:8080", "172.16.0.1", "172.31.255.254",
            "192.168.1.5:8080", "169.254.1.1", "127.0.0.1:8080", "100.64.0.1", "100.127.255.254",
            "[::1]", "[::1]:8080", "[fc00::1]", "[fd12:3456::1]:8080", "[fe80::1]", "[febf::1]",
            "couch", "nas:8080", "localhost:8080", "couch.local", "COUCH.LOCAL", "couch.local.",
            "box.lan", "tv.home", "app.internal", "media.home.arpa", "MEDIA.HOME.ARPA."
        };
        for (String addr : homeBare) {
            List<String> got = ShellConfig.INSTANCE.parseAddressCandidates(addr);
            check("home bare address probes https then http: " + addr,
                got != null && got.size() == 2 &&
                    ("https://" + addr).equals(got.get(0)) &&
                    ("http://" + addr).equals(got.get(1)));
        }
        check("https:// typed is used as typed, and so is http:// with a port",
            Collections.singletonList("https://couch.local")
                .equals(ShellConfig.INSTANCE.parseAddressCandidates("https://couch.local/"))
                && Collections.singletonList("http://192.168.1.5:8080")
                    .equals(ShellConfig.INSTANCE.parseAddressCandidates("http://192.168.1.5:8080/")));
        check("http:// typed without a port tries https:// first",
            Arrays.asList("https://couch.example.org", "http://couch.example.org")
                .equals(ShellConfig.INSTANCE.parseAddressCandidates("http://couch.example.org"))
                && Arrays.asList("https://nas.local/couch", "HTTP://nas.local/couch")
                    .equals(ShellConfig.INSTANCE.parseAddressCandidates("HTTP://nas.local/couch/")));
        check("reject javascript: scheme", ShellConfig.INSTANCE.parseAddressCandidates("javascript:alert(1)") == null);
    }

    private static void testCouchDoor() throws Exception {
        // Word generation: 32 random bytes as 64 lowercase hex chars, distinct per call
        String w1 = CouchDoorGate.Companion.generateWord();
        String w2 = CouchDoorGate.Companion.generateWord();
        check("door word is 64 lowercase hex chars and random per call",
            w1.matches("^[0-9a-f]{64}$") && w2.matches("^[0-9a-f]{64}$") && !w1.equals(w2));

        // Modern WebView (DOCUMENT_START_SCRIPT supported): only exact word opens, repeatable
        CouchDoorGate wordGate = new CouchDoorGate(true, w1);
        check("document start script sets window.__couchWord to the word",
            ("window.__couchWord=\"" + w1 + "\"").equals(wordGate.documentStartScript()));
        check("door gate toString never leaks the word", !wordGate.toString().contains(w1));
        check("door rejects wrong word", !wordGate.mayEnter(w2));
        check("door rejects null word", !wordGate.mayEnter(null));
        check("door rejects empty word", !wordGate.mayEnter(""));
        check("door rejects prefix of word",
            !wordGate.mayEnter(w1.substring(0, 32)) && !wordGate.mayEnter(w1.substring(0, 63)));
        check("door rejects word with trailing char", !wordGate.mayEnter(w1 + "0"));
        String flipped = (w1.charAt(63) == '0' ? "1" : "0");
        check("door rejects word with last nibble changed", !wordGate.mayEnter(w1.substring(0, 63) + flipped));
        check("door opens on right word first time", wordGate.mayEnter(w1));
        check("door opens on right word second time", wordGate.mayEnter(w1));
        wordGate.resetForMainPage();
        check("door with word still checks word after main page reset",
            wordGate.mayEnter(w1) && !wordGate.mayEnter(w2) && !wordGate.mayEnter(null));

        // Old WebView (no DOCUMENT_START_SCRIPT): first come opens, second gets null, reset by main page
        CouchDoorGate legacyGate = new CouchDoorGate(false, w1);
        check("old WebView: first enter opens door", legacyGate.mayEnter(null));
        check("old WebView: second enter is refused", !legacyGate.mayEnter(null));
        check("old WebView: later enter even with word is refused", !legacyGate.mayEnter(w1));
        legacyGate.resetForMainPage();
        check("old WebView: new main page resets door for first caller", legacyGate.mayEnter(""));
        check("old WebView: second caller after reset is refused again", !legacyGate.mayEnter(""));
        legacyGate.wordArrives(true);
        check("old WebView: never goes over to the word", !legacyGate.mayEnter(w1));

        // A WebView that knows words but makes no rule of this one server's address
        wordGate.wordArrives(false);
        wordGate.resetForMainPage();
        check("without a rule for this server: first come opens, second is refused",
            wordGate.mayEnter(null) && !wordGate.mayEnter(null) && !wordGate.mayEnter(w1));
        wordGate.wordArrives(true);
        wordGate.resetForMainPage();
        check("another server with a rule: only the word opens again", !wordGate.mayEnter(null) && wordGate.mayEnter(w1));

        // Reflection: CouchDoor exposes strictly ONE @JavascriptInterface method: enter(String) -> CouchPlayerBridge
        List<Method> publicJsMethods = new ArrayList<>();
        for (Method m : CouchDoor.class.getMethods()) {
            if (m.isAnnotationPresent(JavascriptInterface.class)) {
                publicJsMethods.add(m);
            }
        }
        List<Method> declaredJsMethods = new ArrayList<>();
        for (Method m : CouchDoor.class.getDeclaredMethods()) {
            if (m.isAnnotationPresent(JavascriptInterface.class)) {
                declaredJsMethods.add(m);
            }
        }
        check("CouchDoor has strictly one @JavascriptInterface method (public and declared)",
            publicJsMethods.size() == 1 && declaredJsMethods.size() == 1);
        Method enterMethod = publicJsMethods.get(0);
        check("CouchDoor's sole @JavascriptInterface method is enter(String) returning CouchPlayerBridge",
            "enter".equals(enterMethod.getName())
                && enterMethod.getParameterCount() == 1
                && enterMethod.getParameterTypes()[0] == String.class
                && "org.couch.shell.CouchPlayerBridge".equals(enterMethod.getReturnType().getName()));
    }

    private static void testPlayableAddresses() {
        PlayPlan plan = PlayPlan.INSTANCE;
        check("isPlayable accepts http and https URLs with a host",
            plan.isPlayable("https://media.example/The Lantern Maker (2021).mkv")
                && plan.isPlayable("http://192.168.1.5:8080/live.m3u8")
                && plan.isPlayable("HTTPS://MEDIA.EXAMPLE/sub.vtt")
                && plan.isPlayable("http://[::1]:8080/stream.ts"));
        check("isPlayable refuses file, content, data, intent, other schemes, and missing host",
            !plan.isPlayable("file:///etc/passwd")
                && !plan.isPlayable("content://media/external/video/media/42")
                && !plan.isPlayable("data:text/vtt;base64,V0VCVlRU")
                && !plan.isPlayable("intent://open#Intent;scheme=https;end")
                && !plan.isPlayable("javascript:alert(1)")
                && !plan.isPlayable("rtsp://media.example/live")
                && !plan.isPlayable("ftp://media.example/film.mkv")
                && !plan.isPlayable(null)
                && !plan.isPlayable("")
                && !plan.isPlayable("   ")
                && !plan.isPlayable("/kept/movie-1.vtt")
                && !plan.isPlayable("http://")
                && !plan.isPlayable("https:///etc/passwd")
                && !plan.isPlayable("https://:443/film.mkv")
                && !plan.isPlayable("http:media.example/film.mkv")
                && !plan.isPlayable("https://bad host/film.mkv")
                && !plan.isPlayable("https://media.example:70000/film.mkv")
                && !plan.isPlayable("https://media.example/film.mkv\r\nX: 1"));
    }

    private static void testUpdateSchedule() {
        long t0 = 1_700_000_000_000L;
        long min = 60_000L;
        long hr = 60L * min;
        long day = 24L * hr;

        // Fresh state checks immediately
        CheckScheduleState fresh = new CheckScheduleState(0L, 0L, 0);
        check("fresh state checks immediately", UpdatePolicy.INSTANCE.shouldCheckNow(fresh, t0));

        // Healthy cadence: 6 hours
        CheckScheduleState good = UpdatePolicy.INSTANCE.onGoodCheck(t0);
        check("healthy: not due at 5h59m", !UpdatePolicy.INSTANCE.shouldCheckNow(good, t0 + 6 * hr - min));
        check("healthy: due at 6h", UpdatePolicy.INSTANCE.shouldCheckNow(good, t0 + 6 * hr));
        check("healthy: msUntilNextCheck at +1h is 5h",
            UpdatePolicy.INSTANCE.msUntilNextCheck(good, t0 + hr) == 5 * hr);

        // Opening the app always looks, but not twice within ten minutes
        check("open: a fresh app looks", UpdatePolicy.INSTANCE.shouldCheckOnOpen(fresh, t0));
        check("open: not again after 9m", !UpdatePolicy.INSTANCE.shouldCheckOnOpen(good, t0 + 9 * min));
        check("open: again after 10m, long before the 6h", UpdatePolicy.INSTANCE.shouldCheckOnOpen(good, t0 + 10 * min));
        check("open: looks when the last look lies in the future (wrong clock)",
            UpdatePolicy.INSTANCE.shouldCheckOnOpen(good, t0 - day));

        // Transient server outage (no answer / 5xx / HTML instead of JSON): 15m x 4, then daily
        CheckScheduleState f1 = UpdatePolicy.INSTANCE.onTransientFailure(good, t0 + 6 * hr);
        check("failure 1: not due at 14m", !UpdatePolicy.INSTANCE.shouldCheckNow(f1, t0 + 6 * hr + 14 * min));
        check("failure 1: due at 15m", UpdatePolicy.INSTANCE.shouldCheckNow(f1, t0 + 6 * hr + 15 * min));

        CheckScheduleState f2 = UpdatePolicy.INSTANCE.onTransientFailure(f1, t0 + 6 * hr + 15 * min);
        CheckScheduleState f3 = UpdatePolicy.INSTANCE.onTransientFailure(f2, t0 + 6 * hr + 30 * min);
        CheckScheduleState f4 = UpdatePolicy.INSTANCE.onTransientFailure(f3, t0 + 6 * hr + 45 * min);
        check("failure 4 (4th retry): still retries in 15m",
            UpdatePolicy.INSTANCE.shouldCheckNow(f4, t0 + 6 * hr + 60 * min));

        CheckScheduleState f5 = UpdatePolicy.INSTANCE.onTransientFailure(f4, t0 + 6 * hr + 60 * min);
        check("after 4 retries (failure 5): NOT due at 15m",
            !UpdatePolicy.INSTANCE.shouldCheckNow(f5, t0 + 6 * hr + 75 * min));
        check("after 4 retries (failure 5): NOT due at 23h",
            !UpdatePolicy.INSTANCE.shouldCheckNow(f5, t0 + 6 * hr + 60 * min + 23 * hr));
        check("after 4 retries (failure 5): due at 24h (daily)",
            UpdatePolicy.INSTANCE.shouldCheckNow(f5, t0 + 6 * hr + 60 * min + day));

        // Recovery back to healthy resets failure counter to 6h cadence
        CheckScheduleState recovered = UpdatePolicy.INSTANCE.onGoodCheck(t0 + 2 * day);
        check("recovery resets transientFailures to 0", recovered.getTransientFailures() == 0);
        check("recovery restores 6h cadence",
            UpdatePolicy.INSTANCE.shouldCheckNow(recovered, t0 + 2 * day + 6 * hr));
    }

    private static void testPermissionAndInstallPlan() {
        long t0 = 1_700_000_000_000L;
        long day = 24L * 60L * 60L * 1000L;
        long week = 7L * day;

        // First-start permission prompt
        check("first start after server answers (ungranted) -> ask permission",
            UpdatePolicy.INSTANCE.shouldShowInstallPermissionPrompt(
                false, false, false, false, true, false, 0L, t0));
        check("already granted -> NEVER ask permission",
            !UpdatePolicy.INSTANCE.shouldShowInstallPermissionPrompt(
                true, false, false, false, true, true, 0L, t0));
        check("settings unavailable -> NEVER ask permission again",
            !UpdatePolicy.INSTANCE.shouldShowInstallPermissionPrompt(
                false, true, false, false, true, true, 0L, t0));
        check("during playback -> NEVER ask permission",
            !UpdatePolicy.INSTANCE.shouldShowInstallPermissionPrompt(
                false, false, true, true, false, true, t0 - 10 * day, t0));

        // After "Later" or returning ungranted
        check("after first start, NO update waiting -> do not ask even after 10 days",
            !UpdatePolicy.INSTANCE.shouldShowInstallPermissionPrompt(
                false, false, false, true, false, false, t0 - 10 * day, t0));
        check("after first start, update waiting but < 1 week -> do not ask",
            !UpdatePolicy.INSTANCE.shouldShowInstallPermissionPrompt(
                false, false, false, true, false, true, t0 - 6 * day, t0));
        check("after first start, update waiting and >= 1 week -> ask again",
            UpdatePolicy.INSTANCE.shouldShowInstallPermissionPrompt(
                false, false, false, true, false, true, t0 - week, t0));

        // Android 12+ (SDK 34) quiet install & fallback on STATUS_PENDING_USER_ACTION
        check("Android 14 foreground -> waits for background (NONE)",
            UpdatePolicy.INSTANCE.decideInstallAction(
                34, true, false, true, 2L, 1L, -1L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("Android 14 background during playback -> NONE",
            UpdatePolicy.INSTANCE.decideInstallAction(
                34, false, true, true, 2L, 1L, -1L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("Android 14 background idle -> COMMIT_QUIET",
            UpdatePolicy.INSTANCE.decideInstallAction(
                34, false, false, true, 2L, 1L, -1L, 0L, 0L, false, t0) == InstallAction.COMMIT_QUIET);

        // After Android answered STATUS_PENDING_USER_ACTION for v2 (quietBlockedVersion == 2)
        check("Android 14 quiet-blocked v2 in background -> NONE (does not loop quiet)",
            UpdatePolicy.INSTANCE.decideInstallAction(
                34, false, false, true, 2L, 1L, 2L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("Android 14 quiet-blocked v2 on next foreground open -> COMMIT_USER_PROMPT",
            UpdatePolicy.INSTANCE.decideInstallAction(
                34, true, false, true, 2L, 1L, 2L, 0L, 0L, false, t0) == InstallAction.COMMIT_USER_PROMPT);
        check("Android 14 quiet-blocked v2 during playback -> NONE",
            UpdatePolicy.INSTANCE.decideInstallAction(
                34, true, true, true, 2L, 1L, 2L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("Android 14 quiet-blocked v2 respects weekly cooldown",
            UpdatePolicy.INSTANCE.decideInstallAction(
                34, true, false, true, 2L, 1L, 2L, 0L, t0 - 3 * day, false, t0) == InstallAction.NONE);
        check("Android 14 quiet-blocked v2 prompts again after 7 days",
            UpdatePolicy.INSTANCE.decideInstallAction(
                34, true, false, true, 2L, 1L, 2L, 0L, t0 - week, false, t0) == InstallAction.COMMIT_USER_PROMPT);

        // Next version (v3) tries the quiet road again even though v2 was blocked!
        check("Android 14 newer v3 tries COMMIT_QUIET again in background",
            UpdatePolicy.INSTANCE.decideInstallAction(
                34, false, false, true, 3L, 1L, 2L, 0L, t0, false, t0) == InstallAction.COMMIT_QUIET);

        // Below Android 12 (SDK 29)
        check("Android 10 background -> NONE",
            UpdatePolicy.INSTANCE.decideInstallAction(
                29, false, false, true, 2L, 1L, -1L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("Android 10 foreground open -> COMMIT_USER_PROMPT",
            UpdatePolicy.INSTANCE.decideInstallAction(
                29, true, false, true, 2L, 1L, -1L, 0L, 0L, false, t0) == InstallAction.COMMIT_USER_PROMPT);
        check("Android 10 respects decline for 7 days",
            UpdatePolicy.INSTANCE.decideInstallAction(
                29, true, false, true, 2L, 1L, -1L, t0 + 5 * day, 0L, false, t0) == InstallAction.NONE);

        // A question is about one version: somebody who said yes (or no) to v2 yesterday is asked about v3 today
        UpdatePolicy up = UpdatePolicy.INSTANCE;
        check("Android 11 asked about v2 yesterday -> asks about v3 today",
            up.decideInstallAction(30, true, false, true, 3L, 2L, -1L,
                up.silenceFor(3L, 2L, t0 + 6 * day), up.silenceFor(3L, 2L, t0 - day), false, t0) == InstallAction.COMMIT_USER_PROMPT);
        check("Android 11 said no to v3 yesterday -> not asked about v3 again",
            up.decideInstallAction(30, true, false, true, 3L, 2L, -1L,
                up.silenceFor(3L, 3L, t0 + 6 * day), up.silenceFor(3L, 3L, t0 - day), false, t0) == InstallAction.NONE);
        check("Android 11 with a question of an older Couch that kept no version -> asks",
            up.decideInstallAction(30, true, false, true, 3L, 2L, -1L,
                up.silenceFor(3L, -1L, t0 + 6 * day), up.silenceFor(3L, -1L, t0 - day), false, t0) == InstallAction.COMMIT_USER_PROMPT);
    }

    private static void testWebViewChoice() {
        check("MIN_MODERN_CHROMIUM_MAJOR is 105", WebViewCompat.MIN_MODERN_CHROMIUM_MAJOR == 105);
        check("parse packageVersionName 104.0.5112.97 -> 104",
            Integer.valueOf(104).equals(WebViewCompat.INSTANCE.parseChromiumMajor("104.0.5112.97", null)));
        check("parse packageVersionName 105.0.5195.79 -> 105",
            Integer.valueOf(105).equals(WebViewCompat.INSTANCE.parseChromiumMajor("105.0.5195.79", null)));
        check("parse UA fallback Chrome/95.0.4638.74 -> 95",
            Integer.valueOf(95).equals(WebViewCompat.INSTANCE.parseChromiumMajor(
                null, "Mozilla/5.0 (Linux; Android 11) AppleWebKit/537.36 Chrome/95.0.4638.74 Mobile Safari/537.36")));
        check("unknown version -> null (does not force legacy)",
            WebViewCompat.INSTANCE.parseChromiumMajor(null, null) == null &&
                !WebViewCompat.INSTANCE.needsLegacyBundle(null));

        check("104 needs legacy bundle", WebViewCompat.INSTANCE.needsLegacyBundle(104));
        check("105 does NOT need legacy bundle", !WebViewCompat.INSTANCE.needsLegacyBundle(105));
        check("128 does NOT need legacy bundle", !WebViewCompat.INSTANCE.needsLegacyBundle(128));

        // Modern WebView: never probes /t56/, opens /
        AtomicInteger modernProbes = new AtomicInteger(0);
        LegacyRouteChooser modern = new LegacyRouteChooser(120, url -> {
            modernProbes.incrementAndGet();
            return true;
        });
        check("modern WebView opens / directly",
            "https://couch.example.net/?view=tv&chrome=0".equals(modern.resolveUrl("https://couch.example.net", true)));
        check("modern WebView makes 0 /t56/ probes", modernProbes.get() == 0);

        // Old WebView when /t56/ answers -> opens /t56/, probed strictly ONCE per start
        AtomicInteger oldOkProbes = new AtomicInteger(0);
        LegacyRouteChooser oldOk = new LegacyRouteChooser(104, url -> {
            oldOkProbes.incrementAndGet();
            return "https://couch.example.net/t56/".equals(url);
        });
        check("old WebView with /t56/ opens /t56/?view=tv&chrome=0",
            "https://couch.example.net/t56/?view=tv&chrome=0".equals(oldOk.resolveUrl("https://couch.example.net", true)));
        check("second call reuses cached probe on phone too",
            "https://couch.example.net/t56/?view=phone&chrome=0".equals(oldOk.resolveUrl("https://couch.example.net", false)));
        check("old WebView probes /t56/ only ONCE per start", oldOkProbes.get() == 1);

        // Old WebView when /t56/ does NOT answer -> falls back to /, probed strictly ONCE
        AtomicInteger oldMissingProbes = new AtomicInteger(0);
        LegacyRouteChooser oldMissing = new LegacyRouteChooser(95, url -> {
            oldMissingProbes.incrementAndGet();
            return false;
        });
        check("old WebView without /t56/ falls back to /",
            "https://couch.example.net/?view=tv&chrome=0".equals(oldMissing.resolveUrl("https://couch.example.net", true)));
        // Old WebView without internet / failed probe uses cached offline copy's basePath (Finding 15)
        PhonePlaybackPolicy ppp = PhonePlaybackPolicy.INSTANCE;
        check("old WebView offline with /t56 cached copy opens /t56/",
            ppp.shouldUseLegacyOfflineAware(false, null, "/t56"));
        check("old WebView offline with root cached copy opens /",
            !ppp.shouldUseLegacyOfflineAware(false, null, ""));
        check("old WebView offline with no cached copy opens /",
            !ppp.shouldUseLegacyOfflineAware(false, null, null));
        check("old WebView online when /t56/ probe failed falls back to cached /t56",
            ppp.shouldUseLegacyOfflineAware(true, Boolean.FALSE, "/t56"));
        check("old WebView online when /t56/ probe failed with root cache opens /",
            !ppp.shouldUseLegacyOfflineAware(true, Boolean.FALSE, ""));
        check("old WebView online when /t56/ probe succeeded opens /t56/ even without cache",
            ppp.shouldUseLegacyOfflineAware(true, Boolean.TRUE, null));
    }

    private static Set<String> extractApkCertDigests(File apk) throws Exception {
        ApkVerifier.Result res = new ApkVerifier.Builder(apk).build().verify();
        if (!res.isVerified()) {
            throw new AssertionError("APK signature invalid: " + apk);
        }
        Set<String> digests = new LinkedHashSet<>();
        for (X509Certificate cert : res.getSignerCertificates()) {
            digests.add(UpdateVerifier.INSTANCE.sha256Hex(cert.getEncoded()));
        }
        return digests;
    }

    private static String[] extractApkPkgAndVersion(File apk) throws Exception {
        Process p = new ProcessBuilder(
            "/opt/android-sdk/build-tools/35.0.0/aapt2", "dump", "badging", apk.getAbsolutePath()
        ).start();
        String firstLine;
        try (BufferedReader br = new BufferedReader(new InputStreamReader(p.getInputStream()))) {
            firstLine = br.readLine();
        }
        p.waitFor();
        Matcher mp = Pattern.compile("name='([^']+)'").matcher(firstLine);
        Matcher mv = Pattern.compile("versionCode='([0-9]+)'").matcher(firstLine);
        if (!mp.find() || !mv.find()) {
            throw new AssertionError("Unexpected aapt2 output: " + firstLine);
        }
        return new String[] { mp.group(1), mv.group(1) };
    }

    private static void testRealApkVerification(
        File v1Apk,
        File v2Apk,
        File v2ManifestFile,
        File wrongKeyApk,
        File wrongPkgApk
    ) throws Exception {
        String manifestJson = Files.readString(v2ManifestFile.toPath(), StandardCharsets.UTF_8);
        UpdateManifest manifest = UpdateVerifier.INSTANCE.parseManifest(manifestJson);
        check("parseManifest accepts real v2 android.json", manifest != null && manifest.getVersionCode() == 2L);
        check("real v2 APK matches manifest size + sha256",
            UpdateVerifier.INSTANCE.verifyFileSizeAndSha256(v2Apk, manifest.getSize(), manifest.getSha256()));
        check("same-origin https URL allowed; downgrade & foreign origin refused",
            UpdateVerifier.INSTANCE.isAllowedUpdateUrl("https://couch.example.net", "https://couch.example.net/app/couch-2.apk") &&
                !UpdateVerifier.INSTANCE.isAllowedUpdateUrl("https://couch.example.net", "http://couch.example.net/app/couch-2.apk") &&
                !UpdateVerifier.INSTANCE.isAllowedUpdateUrl("https://couch.example.net", "https://evil.example.net/app/couch-2.apk"));

        String[] v1Meta = extractApkPkgAndVersion(v1Apk);
        String[] v2Meta = extractApkPkgAndVersion(v2Apk);
        String[] wrongKeyMeta = extractApkPkgAndVersion(wrongKeyApk);
        String[] wrongPkgMeta = extractApkPkgAndVersion(wrongPkgApk);

        Set<String> v1Certs = extractApkCertDigests(v1Apk);
        Set<String> v2Certs = extractApkCertDigests(v2Apk);
        Set<String> wrongKeyCerts = extractApkCertDigests(wrongKeyApk);
        Set<String> wrongPkgCerts = extractApkCertDigests(wrongPkgApk);

        check("UpdateVerifier ACCEPTS v2 over v1 (same pkg net.example.couch, same key)",
            UpdateVerifier.INSTANCE.verifyPackageMetadata(
                v1Meta[0], Long.parseLong(v1Meta[1]), manifest.getVersionCode(), v1Certs,
                v2Meta[0], Long.parseLong(v2Meta[1]), v2Certs
            ));

        check("UpdateVerifier REFUSES wrong signing key (same pkg net.example.couch, v2 > v1)",
            !UpdateVerifier.INSTANCE.verifyPackageMetadata(
                v1Meta[0], Long.parseLong(v1Meta[1]), manifest.getVersionCode(), v1Certs,
                wrongKeyMeta[0], Long.parseLong(wrongKeyMeta[1]), wrongKeyCerts
            ));

        check("UpdateVerifier REFUSES different package name (org.couch.shell vs net.example.couch)",
            !UpdateVerifier.INSTANCE.verifyPackageMetadata(
                v1Meta[0], Long.parseLong(v1Meta[1]), Long.parseLong(wrongPkgMeta[1]), v1Certs,
                wrongPkgMeta[0], Long.parseLong(wrongPkgMeta[1]), wrongPkgCerts
            ));

        check("UpdateVerifier REFUSES same version (v2 over v2)",
            !UpdateVerifier.INSTANCE.verifyPackageMetadata(
                v2Meta[0], Long.parseLong(v2Meta[1]), manifest.getVersionCode(), v2Certs,
                v2Meta[0], Long.parseLong(v2Meta[1]), v2Certs
            ));
    }

    private static void testVoiceLogicAndGate() {
        // 1. Language tag mapping (all 20 Couch languages + full tags + fallbacks)
        check("voice lang nl -> nl-NL", "nl-NL".equals(VoiceLogic.INSTANCE.toLanguageTag("nl", "en-US")));
        check("voice lang en -> en-US", "en-US".equals(VoiceLogic.INSTANCE.toLanguageTag("en", "nl-NL")));
        check("voice lang de -> de-DE", "de-DE".equals(VoiceLogic.INSTANCE.toLanguageTag("de", "en-US")));
        check("voice lang nb -> nb-NO", "nb-NO".equals(VoiceLogic.INSTANCE.toLanguageTag("nb", "en-US")));
        check("voice lang no -> nb-NO", "nb-NO".equals(VoiceLogic.INSTANCE.toLanguageTag("no", "en-US")));
        check("voice lang pt -> pt-PT", "pt-PT".equals(VoiceLogic.INSTANCE.toLanguageTag("pt", "en-US")));
        check("voice lang uk -> uk-UA", "uk-UA".equals(VoiceLogic.INSTANCE.toLanguageTag("uk", "en-US")));
        check("voice lang sq -> sq-AL", "sq-AL".equals(VoiceLogic.INSTANCE.toLanguageTag("sq", "en-US")));
        check("voice lang cs -> cs-CZ", "cs-CZ".equals(VoiceLogic.INSTANCE.toLanguageTag("cs", "en-US")));
        check("voice lang el -> el-GR", "el-GR".equals(VoiceLogic.INSTANCE.toLanguageTag("el", "en-US")));
        check("voice lang already full nl-BE kept", "nl-BE".equals(VoiceLogic.INSTANCE.toLanguageTag("nl-BE", "en-US")));
        check("voice lang underscore en_gb normalized", "en-GB".equals(VoiceLogic.INSTANCE.toLanguageTag("en_gb", "en-US")));
        check("voice lang blank falls back to device tag", "nl-NL".equals(VoiceLogic.INSTANCE.toLanguageTag("  ", "nl-NL")));
        check("voice lang unknown falls back to en-US", "en-US".equals(VoiceLogic.INSTANCE.toLanguageTag("zz", "")));

        // 2. Availability & permanent refusal
        check("canListen true before asking", VoiceLogic.INSTANCE.canListen(true, false, false, false));
        check("canListen true after one denial (rationale true)", VoiceLogic.INSTANCE.canListen(true, false, true, true));
        check("canListen false after permanent denial", !VoiceLogic.INSTANCE.canListen(true, false, true, false));
        check("canListen true when granted later in Settings", VoiceLogic.INSTANCE.canListen(true, true, true, false));
        check("canListen false when SpeechRecognizer unavailable", !VoiceLogic.INSTANCE.canListen(false, true, false, false));

        // 3. Error mapping & 12-second timeout constant
        check("timeout is 12 seconds", VoiceLogic.TIMEOUT_MS == 12_000L);
        check("ERROR_NO_MATCH -> silence", "silence".equals(VoiceLogic.INSTANCE.mapSpeechError(VoiceLogic.ERROR_NO_MATCH)));
        check("ERROR_SPEECH_TIMEOUT -> silence", "silence".equals(VoiceLogic.INSTANCE.mapSpeechError(VoiceLogic.ERROR_SPEECH_TIMEOUT)));
        check("ERROR_INSUFFICIENT_PERMISSIONS -> refused", "refused".equals(VoiceLogic.INSTANCE.mapSpeechError(VoiceLogic.ERROR_INSUFFICIENT_PERMISSIONS)));
        check("other error -> failed", "failed".equals(VoiceLogic.INSTANCE.mapSpeechError(2)));

        // 4. VoiceSessionGate: exactly one end per listen; error after result ignored
        VoiceSessionGate gate = new VoiceSessionGate();
        VoiceStartResult s1 = gate.start();
        check("first start has no previous end", s1.getPreviousEnded() == null && s1.getSessionId() == 1);
        VoiceEvent ready1 = gate.onReady(s1.getSessionId());
        check("onReady emits listening once", ready1 != null && "listening".equals(ready1.getState()));
        check("second onReady is ignored", gate.onReady(s1.getSessionId()) == null);
        VoiceEvent p1 = gate.onPartial(s1.getSessionId(), "  du ");
        check("partial trims and sets final=false", p1 != null && "heard".equals(p1.getState()) && "du".equals(p1.getText()) && !p1.isFinal());
        check("blank partial is ignored", gate.onPartial(s1.getSessionId(), "   ") == null);
        VoiceEvent fin1 = gate.onResults(s1.getSessionId(), "dune");
        check("final result emits heard with final=true", fin1 != null && "heard".equals(fin1.getState()) && "dune".equals(fin1.getText()) && fin1.isFinal());
        check("error after result is NOT reported", gate.onError(s1.getSessionId(), 7) == null);
        check("timeout after result is NOT reported", gate.onTimeout(s1.getSessionId()) == null);
        check("stop after result is NOT reported", gate.stop() == null);
        check("partial after result is NOT reported", gate.onPartial(s1.getSessionId(), "late") == null);

        // 5. Empty result -> silence
        VoiceStartResult s2 = gate.start();
        VoiceEvent emptyRes = gate.onResults(s2.getSessionId(), "   ");
        check("empty final result emits off(silence)", emptyRes != null && "off".equals(emptyRes.getState()) && "silence".equals(emptyRes.getWhy()));

        // 6. 12-second timeout -> failed; late results ignored
        VoiceStartResult s3 = gate.start();
        VoiceEvent timedOut = gate.onTimeout(s3.getSessionId());
        check("timeout emits off(failed)", timedOut != null && "off".equals(timedOut.getState()) && "failed".equals(timedOut.getWhy()));
        check("results after timeout ignored", gate.onResults(s3.getSessionId(), "late") == null);

        // 7. Second listen ends first with stopped; stale callbacks from first ignored
        VoiceStartResult s4 = gate.start();
        VoiceStartResult s5 = gate.start();
        check("second listen ends first with stopped",
            s5.getPreviousEnded() != null && "off".equals(s5.getPreviousEnded().getState()) && "stopped".equals(s5.getPreviousEnded().getWhy()));
        check("stale session 4 callbacks ignored",
            gate.onReady(s4.getSessionId()) == null && gate.onResults(s4.getSessionId(), "old") == null && gate.onError(s4.getSessionId(), 7) == null);
        VoiceEvent stop5 = gate.stop();
        check("stop ends active session once", stop5 != null && "off".equals(stop5.getState()) && "stopped".equals(stop5.getWhy()));
        check("second stop does nothing", gate.stop() == null);

        // 8. Permission flow
        VoiceStartResult s6 = gate.start();
        VoiceEvent refused = gate.onPermissionResult(s6.getSessionId(), false);
        check("permission denied emits off(refused)", refused != null && "off".equals(refused.getState()) && "refused".equals(refused.getWhy()));
        check("error after permission refusal ignored", gate.onError(s6.getSessionId(), 9) == null);

        VoiceStartResult s7 = gate.start();
        check("permission granted keeps session active", gate.onPermissionResult(s7.getSessionId(), true) == null && gate.isActive(s7.getSessionId()));
        gate.cancelSilently();
        check("cancelSilently ends session quietly", !gate.isActive(s7.getSessionId()) && gate.stop() == null);
    }

    private static void testPlayPlan() {
        PlayPlan plan = PlayPlan.INSTANCE;
        long mb = 1024L * 1024L;
        long gb = 1000L * 1000L * 1000L;
        long twoHours = 2L * 60L * 60L * 1000L;

        // The reason that goes into the logbook
        check("the reason is the innermost cause",
            "IllegalArgumentException: Loudness controller does not contain android.media.MediaCodec@50af45c".equals(plan.whyOf(
                new RuntimeException("Unexpected runtime error",
                    new IllegalArgumentException("Loudness controller does not contain android.media.MediaCodec@50af45c")))));
        check("a reason never has an address in it",
            "IOException: Unable to connect to <address> now".equals(plan.whyOf(new java.io.IOException("Unable to connect\n to https://a.example/x?token=1 now"))));
        check("a cause without words gives its kind", "NullPointerException".equals(plan.whyOf(new RuntimeException("x", new NullPointerException()))));
        check("a long reason is cut", plan.whyOf(new RuntimeException("y".repeat(400))).length() == 160);

        // Memory: enough ahead, a share behind, never more than 55 percent of what the app may use
        int large = plan.bufferBytes(512L * mb);
        check("large heap holds 184 MB of film", large == 184L * mb);
        check("small heap stays under 55 percent", plan.bufferBytes(192L * mb) == 192L * mb * 55L / 100L);
        check("tiny heap still holds something", plan.bufferBytes(8L * mb) == 16L * mb);

        // Behind the picture: light files 40 seconds, heavy files short or nothing, unknown files nothing
        check("light episode keeps 40 s behind", plan.behindMs(large, 800_000_000L, 55L * 60_000L) == 40_000);
        check("7.7 GB film keeps 35 s behind", plan.behindMs(large, 7_700_000_000L, twoHours) == 35_000);
        check("25 GB film keeps 10 s behind", plan.behindMs(large, 25L * gb, twoHours) == 10_000);
        check("60 GB film keeps 5 s behind", plan.behindMs(large, 60L * gb, twoHours) == 5_000);
        check("80 GB film keeps nothing behind", plan.behindMs(large, 80L * gb, twoHours) == 0);
        check("small heap keeps less behind", plan.behindMs(plan.bufferBytes(192L * mb), 7_700_000_000L, twoHours) == 25_000);
        check("unknown size keeps nothing behind", plan.behindMs(large, 0L, twoHours) == 0);
        check("unknown length keeps nothing behind", plan.behindMs(large, gb, 0L) == 0);
        check("wrong numbers keep nothing behind", plan.behindMs(large, -5L, -5L) == 0);

        // The saved place
        check("place waits for the length", plan.placeMs(0.5, -9223372036854775807L) == null);
        check("place is a part of the real length", Long.valueOf(131_585L).equals(plan.placeMs(0.148, 889_093L)));
        check("almost over begins again", !plan.isPart(0.98) && plan.placeMs(0.99, twoHours) == null);
        check("no place begins at the beginning", !plan.isPart(0.0) && !plan.isPart(Double.NaN) && plan.placeMs(0.0, twoHours) == null);

        // A live channel without a picture: a finished list with a few seconds of black
        check("a finished list of 15 s is an empty channel", plan.isEmptyChannel(true, false, 15_000L));
        check("a channel that goes on is never empty", !plan.isEmptyChannel(true, true, 48_000L));
        check("a channel without a length is never empty", !plan.isEmptyChannel(true, false, -9223372036854775807L));
        check("a long finished list is something to watch", !plan.isEmptyChannel(true, false, 3_600_000L));
        check("a short film is no channel", !plan.isEmptyChannel(false, false, 15_000L));

        // Sound over a black screen, or a picture in silence: the player calls that playing
        check("a picture nobody can see is a fault", "NO_PICTURE".equals(plan.missing(true, false, true, true, false)));
        check("a channel without its picture is a fault too", "NO_PICTURE".equals(plan.missing(true, false, true, true, true)));
        check("a film in silence is a fault", "NO_SOUND".equals(plan.missing(true, true, true, false, false)));
        check("a channel in silence stays", plan.missing(true, true, true, false, true) == null);
        check("a film with both is fine", plan.missing(true, true, true, true, false) == null);
        check("a silent film without a sound track is fine", plan.missing(true, true, false, false, false) == null);
        check("a radio channel has no picture to miss", plan.missing(false, false, true, true, true) == null);
        check("nothing known yet is no fault", plan.missing(false, false, false, false, false) == null);

        // Shorter back buffer when a heavy version runs on a player built for a light one (Finding 1)
        long pos100s = 100_000_000L;
        check("heavy after light discards down to wanted 5 s back buffer",
            plan.discardToUs(pos100s - 40_000_000L, true, 40_000, 5_000) == pos100s - 5_000_000L);
        check("heavy wanting 0 s back buffer discards up to current position, never past",
            plan.discardToUs(pos100s - 40_000_000L, true, 40_000, 0) == pos100s);
        check("negative wanted back buffer clamps to 0 and never discards past current position",
            plan.discardToUs(pos100s - 40_000_000L, true, 40_000, -10_000) == pos100s);
        check("Media3 emergency valve (toKeyframe=false, pos passed directly) is never pushed past film position",
            plan.discardToUs(pos100s, false, 40_000, 5_000) == pos100s);
        check("lighter after heavier leaves discard position unchanged",
            plan.discardToUs(pos100s - 5_000_000L, true, 5_000, 40_000) == pos100s - 5_000_000L);
        check("equal built and wanted leaves discard position unchanged",
            plan.discardToUs(pos100s - 40_000_000L, true, 40_000, 40_000) == pos100s - 40_000_000L);
        check("wrapped preload cause strips stream address and token (Finding 4)",
            "IOException: Failed <address>".equals(plan.whyOf(
                new RuntimeException("outer", new java.io.IOException("Failed https://secret.host/s/1?token=abc")))));
    }

    private static void testPhoneQuietUpdatePolicy() {
        long t0 = 1_700_000_000_000L;
        long min = 60_000L;
        long halfHour = 30L * min;

        check("PHONE_QUIET_BG_DELAY_MS is 30 minutes", UpdatePolicy.PHONE_QUIET_BG_DELAY_MS == halfHour);

        // TV stays immediate in background (0 ms) on Android 12+
        check("TV Android 14 background idle at 0 ms -> COMMIT_QUIET immediately",
            UpdatePolicy.INSTANCE.decideInstallAction(
                true, 34, false, false, false, false, 0L,
                true, 6L, 5L, -1L, 0L, 0L, false, t0) == InstallAction.COMMIT_QUIET);

        // Phone Android 12+ waits 30 min in background with nothing loaded and no PiP
        check("phone Android 14 bg 0 ms, nothing loaded, no PiP -> SCHEDULE_QUIET",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 34, false, false, false, false, 0L,
                true, 6L, 5L, -1L, 0L, 0L, false, t0) == InstallAction.SCHEDULE_QUIET);
        check("phone Android 14 bg 29m59s -> still SCHEDULE_QUIET",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 34, false, false, false, false, halfHour - 1_000L,
                true, 6L, 5L, -1L, 0L, 0L, false, t0) == InstallAction.SCHEDULE_QUIET);
        check("remaining delay at 29m59s is 1s",
            UpdatePolicy.INSTANCE.remainingPhoneQuietDelayMs(halfHour - 1_000L) == 1_000L);
        check("phone Android 14 bg 30m, nothing loaded, no PiP -> COMMIT_QUIET",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 34, false, false, false, false, halfHour,
                true, 6L, 5L, -1L, 0L, 0L, false, t0) == InstallAction.COMMIT_QUIET);
        check("remaining delay at 30m is 0",
            UpdatePolicy.INSTANCE.remainingPhoneQuietDelayMs(halfHour) == 0L);

        // Never quietly installs on phone while a film is loaded (even paused/hibernated) or PiP is open or in foreground
        check("phone Android 14 bg 60m with paused/loaded film -> NONE",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 34, false, false, true, false, 60L * min,
                true, 6L, 5L, -1L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("phone Android 14 bg 60m with PiP open -> NONE",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 34, false, false, false, true, 60L * min,
                true, 6L, 5L, -1L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("phone Android 14 foreground -> NONE",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 34, true, false, false, false, 60L * min,
                true, 6L, 5L, -1L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("phone Android 14 bg 60m without install permission -> NONE",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 34, false, false, false, false, 60L * min,
                false, 6L, 5L, -1L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("phone Android 14 quiet-blocked v6 in bg 60m -> NONE",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 34, false, false, false, false, 60L * min,
                true, 6L, 5L, 6L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("phone Android 14 quiet-blocked v6 in foreground (no PiP) -> COMMIT_USER_PROMPT",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 34, true, false, false, false, 0L,
                true, 6L, 5L, 6L, 0L, 0L, false, t0) == InstallAction.COMMIT_USER_PROMPT);
        check("phone Android 14 quiet-blocked v6 in PiP -> NONE",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 34, true, false, false, true, 0L,
                true, 6L, 5L, 6L, 0L, 0L, false, t0) == InstallAction.NONE);
        check("phone Android 10 bg 60m -> NONE (never quiet below Android 12)",
            UpdatePolicy.INSTANCE.decideInstallAction(
                false, 29, false, false, false, false, 60L * min,
                true, 6L, 5L, -1L, 0L, 0L, false, t0) == InstallAction.NONE);
    }

    private static void testPhoneBackgroundAndPipTable() {
        PhonePlaybackPolicy p = PhonePlaybackPolicy.INSTANCE;

        // TV behaviour: completely unchanged across APIs
        check("TV pauses on onPause()", p.shouldPauseOnHostPause(true));
        check("phone does NOT pause on onPause() (so PiP stays playing)", !p.shouldPauseOnHostPause(false));
        for (int sdk : new int[] { 24, 29, 34, 36 }) {
            LeaveOutcome tvStop = p.decideLeave(
                true, sdk, LeaveTrigger.STOP_IN_BG, PlaybackKind.PLAYING, true, true, true, false, false, false);
            check("TV STOP_IN_BG SDK " + sdk + " -> STOP_AND_NOTIFY_PAGE, 0ms WebView pause, no 3m timer",
                tvStop.getAction() == BackgroundAction.STOP_AND_NOTIFY_PAGE &&
                    Long.valueOf(0L).equals(tvStop.getScheduleWebViewPauseMs()) &&
                    tvStop.getScheduleDecoderReleaseMs() == null);
            LeaveOutcome tvLeave = p.decideLeave(
                true, sdk, LeaveTrigger.USER_LEAVE_HINT, PlaybackKind.PLAYING, true, true, true, false, false, false);
            check("TV USER_LEAVE_HINT SDK " + sdk + " -> NONE (never PiP)",
                tvLeave.getAction() == BackgroundAction.NONE);
            check("TV never offers PiP SDK " + sdk,
                !p.canOfferPip(true, sdk, true, true, PlaybackKind.PLAYING, false, false) &&
                    !p.shouldEnableAutoEnterPip(true, sdk, true, true, PlaybackKind.PLAYING, false, false));
        }

        // Phone: state x way of leaving x API
        // 1. Playing + USER_LEAVE_HINT across API 23..36
        check("phone API 23 playing leave -> NONE (no PiP)",
            p.decideLeave(false, 23, LeaveTrigger.USER_LEAVE_HINT, PlaybackKind.PLAYING, true, true, true, false, false, false)
                .getAction() == BackgroundAction.NONE);
        check("phone API 25 playing leave -> NONE (no PiP)",
            p.decideLeave(false, 25, LeaveTrigger.USER_LEAVE_HINT, PlaybackKind.PLAYING, true, true, true, false, false, false)
                .getAction() == BackgroundAction.NONE);
        check("phone API 26 playing leave -> ENTER_PIP, autoEnter false",
            p.decideLeave(false, 26, LeaveTrigger.USER_LEAVE_HINT, PlaybackKind.PLAYING, true, true, true, false, false, false)
                .getAction() == BackgroundAction.ENTER_PIP &&
                !p.shouldEnableAutoEnterPip(false, 26, true, true, PlaybackKind.PLAYING, false, false));
        check("phone API 30 playing leave -> ENTER_PIP, autoEnter false",
            p.decideLeave(false, 30, LeaveTrigger.USER_LEAVE_HINT, PlaybackKind.PLAYING, true, true, true, false, false, false)
                .getAction() == BackgroundAction.ENTER_PIP &&
                !p.shouldEnableAutoEnterPip(false, 30, true, true, PlaybackKind.PLAYING, false, false));
        check("phone API 31 playing leave -> KEEP_IN_PIP_AUTO, autoEnter true",
            p.decideLeave(false, 31, LeaveTrigger.USER_LEAVE_HINT, PlaybackKind.PLAYING, true, true, true, false, false, false)
                .getAction() == BackgroundAction.KEEP_IN_PIP_AUTO &&
                p.shouldEnableAutoEnterPip(false, 31, true, true, PlaybackKind.PLAYING, false, false));
        check("phone API 36 playing leave -> KEEP_IN_PIP_AUTO, autoEnter true",
            p.decideLeave(false, 36, LeaveTrigger.USER_LEAVE_HINT, PlaybackKind.PLAYING, true, true, true, false, false, false)
                .getAction() == BackgroundAction.KEEP_IN_PIP_AUTO &&
                p.shouldEnableAutoEnterPip(false, 36, true, true, PlaybackKind.PLAYING, false, false));

        // 2. Moments where PiP must NOT be offered (paused, none, trailer, ended, error, overlay, settings off, no feature, finishing)
        for (PlaybackKind kind : new PlaybackKind[] {
            PlaybackKind.PAUSED, PlaybackKind.NONE, PlaybackKind.TRAILER, PlaybackKind.ENDED, PlaybackKind.ERROR
        }) {
            check("phone API 34 " + kind + " -> no PiP / autoEnter off",
                !p.canOfferPip(false, 34, true, true, kind, false, false) &&
                    !p.shouldEnableAutoEnterPip(false, 34, true, true, kind, false, false) &&
                    p.decideLeave(false, 30, LeaveTrigger.USER_LEAVE_HINT, kind, kind != PlaybackKind.NONE, true, true, false, false, false)
                        .getAction() == BackgroundAction.NONE);
        }
        check("phone overlay visible -> no PiP",
            !p.canOfferPip(false, 34, true, true, PlaybackKind.PLAYING, true, false));
        check("phone AppOps PiP switched off -> no PiP",
            !p.canOfferPip(false, 34, true, false, PlaybackKind.PLAYING, false, false));
        check("phone device lacks PiP feature -> no PiP",
            !p.canOfferPip(false, 34, false, true, PlaybackKind.PLAYING, false, false));
        check("phone finishing -> no PiP",
            !p.canOfferPip(false, 34, true, true, PlaybackKind.PLAYING, false, true));
        check("phone already in PiP -> USER_LEAVE_HINT is NONE",
            p.decideLeave(false, 30, LeaveTrigger.USER_LEAVE_HINT, PlaybackKind.PLAYING, true, true, true, false, true, false)
                .getAction() == BackgroundAction.NONE);

        // 3. Leaving without PiP (STOP_IN_BG): pause & keep + 8s WebView pause + 3m decoder release
        LeaveOutcome bgWithFilm = p.decideLeave(
            false, 34, LeaveTrigger.STOP_IN_BG, PlaybackKind.PAUSED, true, true, true, false, false, false);
        check("phone STOP_IN_BG with film -> PAUSE_AND_KEEP, 8s WebView timer, 3m decoder timer",
            bgWithFilm.getAction() == BackgroundAction.PAUSE_AND_KEEP &&
                Long.valueOf(8_000L).equals(bgWithFilm.getScheduleWebViewPauseMs()) &&
                Long.valueOf(180_000L).equals(bgWithFilm.getScheduleDecoderReleaseMs()));

        LeaveOutcome bgNoFilm = p.decideLeave(
            false, 34, LeaveTrigger.STOP_IN_BG, PlaybackKind.NONE, false, true, true, false, false, false);
        check("phone STOP_IN_BG without film -> NONE, 8s WebView timer, no 3m timer",
            bgNoFilm.getAction() == BackgroundAction.NONE &&
                Long.valueOf(8_000L).equals(bgNoFilm.getScheduleWebViewPauseMs()) &&
                bgNoFilm.getScheduleDecoderReleaseMs() == null);

        // 4. Closing PiP with X -> pause & keep + 8s + 3m timers
        LeaveOutcome pipClose = p.decideLeave(
            false, 34, LeaveTrigger.PIP_CLOSE_BUTTON, PlaybackKind.PLAYING, true, true, true, false, true, false);
        check("phone PIP_CLOSE_BUTTON -> PAUSE_AND_KEEP, 8s + 3m timers",
            pipClose.getAction() == BackgroundAction.PAUSE_AND_KEEP &&
                Long.valueOf(8_000L).equals(pipClose.getScheduleWebViewPauseMs()) &&
                Long.valueOf(180_000L).equals(pipClose.getScheduleDecoderReleaseMs()));

        // 5. Screen lock while playing (full screen or PiP) -> pause & keep
        check("phone SCREEN_LOCK while playing in full screen -> PAUSE_AND_KEEP",
            p.decideLeave(false, 34, LeaveTrigger.SCREEN_LOCK, PlaybackKind.PLAYING, true, true, true, false, false, false)
                .getAction() == BackgroundAction.PAUSE_AND_KEEP);
        check("phone SCREEN_LOCK while playing in PiP -> PAUSE_AND_KEEP",
            p.decideLeave(false, 34, LeaveTrigger.SCREEN_LOCK, PlaybackKind.PLAYING, true, true, true, false, true, false)
                .getAction() == BackgroundAction.PAUSE_AND_KEEP);
        check("phone SCREEN_LOCK while paused -> NONE",
            p.decideLeave(false, 34, LeaveTrigger.SCREEN_LOCK, PlaybackKind.PAUSED, true, true, true, false, false, false)
                .getAction() == BackgroundAction.NONE);

        // 6. 8-second and 3-minute timer guards + PiP exit WebView restore
        check("WEBVIEW_PAUSE_DELAY_MS is 8 seconds", PhonePlaybackPolicy.WEBVIEW_PAUSE_DELAY_MS == 8_000L);
        check("DECODER_RELEASE_DELAY_MS is 3 minutes", PhonePlaybackPolicy.DECODER_RELEASE_DELAY_MS == 180_000L);
        check("8s timer pauses WebView only when phone is stopped and not in PiP",
            p.shouldPauseWebViewAfterDelay(false, false, false) &&
                !p.shouldPauseWebViewAfterDelay(false, true, false) &&
                !p.shouldPauseWebViewAfterDelay(false, false, true) &&
                !p.shouldPauseWebViewAfterDelay(true, false, false));
        check("3m timer releases decoder only when phone is stopped, not in PiP, and media loaded",
            p.shouldReleaseDecoderAfterDelay(false, false, false, true) &&
                !p.shouldReleaseDecoderAfterDelay(false, true, false, true) &&
                !p.shouldReleaseDecoderAfterDelay(false, false, true, true) &&
                !p.shouldReleaseDecoderAfterDelay(false, false, false, false) &&
                !p.shouldReleaseDecoderAfterDelay(true, false, false, true));
        check("PiP exit restores WebView only when returning to full screen (started, no overlay, server open)",
            p.shouldRestoreWebViewOnPipExit(true, false, true) &&
                !p.shouldRestoreWebViewOnPipExit(false, false, true) &&
                !p.shouldRestoreWebViewOnPipExit(true, true, true) &&
                !p.shouldRestoreWebViewOnPipExit(true, false, false));
    }

    private static void testPipAspectRatioAndSeek() {
        PhonePlaybackPolicy p = PhonePlaybackPolicy.INSTANCE;

        AspectRatio hd = p.clampAspectRatio(1920, 1080, 1f);
        check("1920x1080 -> 16:9", hd.getWidth() == 16 && hd.getHeight() == 9);

        AspectRatio sd = p.clampAspectRatio(1440, 1080, 1f);
        check("1440x1080 -> 4:3", sd.getWidth() == 4 && sd.getHeight() == 3);

        AspectRatio scope = p.clampAspectRatio(3840, 1608, 1f);
        check("3840x1608 (2.388) kept within [0.42, 2.39]",
            scope.asDouble() > 2.38 && scope.asDouble() <= 2.39);

        AspectRatio wide240 = p.clampAspectRatio(1920, 800, 1f);
        check("1920x800 (2.40) clamped to 2.39",
            wide240.getWidth() == 239 && wide240.getHeight() == 100);

        AspectRatio ultraWide = p.clampAspectRatio(4000, 500, 1f);
        check("4000x500 clamped to 2.39",
            ultraWide.getWidth() == 239 && ultraWide.getHeight() == 100);

        AspectRatio vertical = p.clampAspectRatio(1080, 1920, 1f);
        check("1080x1920 -> 9:16", vertical.getWidth() == 9 && vertical.getHeight() == 16);

        AspectRatio tooTall = p.clampAspectRatio(300, 1000, 1f);
        check("300x1000 (0.30) clamped to 0.42",
            tooTall.getWidth() == 21 && tooTall.getHeight() == 50 && Math.abs(tooTall.asDouble() - 0.42) < 1e-9);

        AspectRatio anamorphic = p.clampAspectRatio(720, 576, 1.4222f);
        check("anamorphic 720x576 (par 1.4222) -> ~16:9",
            Math.abs(anamorphic.asDouble() - 1.778) < 0.002);

        AspectRatio fallbackZero = p.clampAspectRatio(0, 0, 1f);
        AspectRatio fallbackNan = p.clampAspectRatio(1920, 1080, Float.NaN);
        check("unknown or invalid video size falls back to 16:9",
            fallbackZero.getWidth() == 16 && fallbackZero.getHeight() == 9 &&
                fallbackNan.getWidth() == 16 && fallbackNan.getHeight() == 9);

        // PiP back/forward 10 s seek clamping
        check("back 10s clamps at 0", p.seekTargetMs(4_000L, -10_000L, 60_000L) == 0L);
        check("back 10s subtracts cleanly", p.seekTargetMs(25_000L, -10_000L, 60_000L) == 15_000L);
        check("forward 10s clamps at duration", p.seekTargetMs(55_000L, 10_000L, 60_000L) == 60_000L);
        check("forward 10s works when duration unknown", p.seekTargetMs(25_000L, 10_000L, 0L) == 35_000L);
    }

    private static void testMediaCard() {
        MediaCardPolicy m = MediaCardPolicy.INSTANCE;
        check("a film that plays on the screen has a card",
            m.stateOf(false, true, true, PlaybackKind.PLAYING, false) == CardState.PLAYING);
        check("a paused film on the screen keeps its card",
            m.stateOf(false, true, true, PlaybackKind.PAUSED, false) == CardState.PAUSED);
        check("a film paused while a piece is fetched is paused, not loading",
            m.stateOf(false, true, true, PlaybackKind.PAUSED, true) == CardState.PAUSED);
        check("a film that waits for its next piece is loading",
            m.stateOf(false, true, true, PlaybackKind.PLAYING, true) == CardState.LOADING);
        check("a film that is being opened is loading",
            m.stateOf(false, true, true, PlaybackKind.NONE, true) == CardState.LOADING);
        check("nobody sees the film: no card",
            m.stateOf(false, false, true, PlaybackKind.PLAYING, false) == CardState.GONE
                && m.stateOf(false, false, true, PlaybackKind.PAUSED, false) == CardState.GONE);
        check("no film: no card", m.stateOf(false, true, false, PlaybackKind.NONE, false) == CardState.GONE);
        check("a trailer is not a film of its own", m.stateOf(false, true, true, PlaybackKind.TRAILER, false) == CardState.GONE);
        check("at its end, or broken: no card",
            m.stateOf(false, true, true, PlaybackKind.ENDED, false) == CardState.GONE
                && m.stateOf(false, true, true, PlaybackKind.ERROR, false) == CardState.GONE);
        for (PlaybackKind kind : PlaybackKind.values()) {
            check("never a card on a TV: " + kind, m.stateOf(true, true, true, kind, false) == CardState.GONE);
        }

        // android.view.KeyEvent: 126 play, 127 pause, 85 play/pause, 86 stop, 87 next, 88 previous, 89 rewind, 90 fast forward
        check("play on earbuds", m.buttonFor(126) == FilmButton.PLAY);
        check("pause on earbuds", m.buttonFor(127) == FilmButton.PAUSE);
        check("stop on headphones only pauses: the film stays where it is", m.buttonFor(86) == FilmButton.PAUSE);
        check("one button for both", m.buttonFor(85) == FilmButton.PLAY_OR_PAUSE);
        check("next and fast forward are ten seconds on", m.buttonFor(87) == FilmButton.FORWARD && m.buttonFor(90) == FilmButton.FORWARD);
        check("previous and rewind are ten seconds back", m.buttonFor(88) == FilmButton.BACK && m.buttonFor(89) == FilmButton.BACK);
        check("other keys are left alone", m.buttonFor(24) == null && m.buttonFor(4) == null && m.buttonFor(66) == null);

        check("a small picture is read whole", m.pictureSample(640, 640) == 1 && m.pictureSample(1000, 640) == 1);
        check("a big picture is read smaller, never narrower than wanted",
            m.pictureSample(1280, 640) == 2 && m.pictureSample(1920, 640) == 2 && m.pictureSample(3840, 640) == 4);
        check("a picture without a width does no harm", m.pictureSample(0, 640) == 1);

        PhonePlaybackPolicy p = PhonePlaybackPolicy.INSTANCE;
        check("awake while it plays", p.awakeFor(PlaybackKind.PLAYING, true, true, false) == Awake.ALWAYS);
        check("awake while it plays in the small window", p.awakeFor(PlaybackKind.PLAYING, true, false, true) == Awake.ALWAYS);
        check("awake while it is opened", p.awakeFor(PlaybackKind.NONE, true, true, false) == Awake.ALWAYS);
        check("awake for a while when the player still looks for a film", p.awakeFor(PlaybackKind.NONE, false, true, false) == Awake.A_WHILE);
        check("paused, the phone stays on for a while", p.awakeFor(PlaybackKind.PAUSED, true, true, false) == Awake.A_WHILE);
        check("paused in the small window, the phone may go dark", p.awakeFor(PlaybackKind.PAUSED, true, false, true) == Awake.NO);
        check("at its end, the phone stays on for a while", p.awakeFor(PlaybackKind.ENDED, true, true, false) == Awake.A_WHILE);
        check("with a film that broke, the phone stays on for a while", p.awakeFor(PlaybackKind.ERROR, true, true, false) == Awake.A_WHILE);
        check("without a player the phone does what it always does", p.awakeFor(PlaybackKind.NONE, false, false, false) == Awake.NO);

        // Trailers: running stays on, paused/ended/broken get A_WHILE, media card stays GONE (Finding 14)
        PlaybackKind trailerPlaying = p.playbackKind(true, true, true, false, true, "playing", false, true, false, true);
        PlaybackKind trailerPaused = p.playbackKind(true, true, true, false, false, "paused", false, false, false, true);
        PlaybackKind trailerHibernated = p.playbackKind(true, true, true, false, false, "paused", true, false, false, true);
        PlaybackKind trailerEnded = p.playbackKind(true, true, true, false, true, "ended", false, false, false, true);
        PlaybackKind trailerBroken = p.playbackKind(true, true, true, false, false, "error", false, false, false, true);
        PlaybackKind trailerOpening = p.playbackKind(true, true, true, false, true, "loading", false, false, true, false);
        check("running trailer stays always awake and never enters PiP",
            trailerPlaying == PlaybackKind.TRAILER
                && p.awakeFor(trailerPlaying, true, true, false) == Awake.ALWAYS
                && !p.canOfferPip(false, 34, true, true, trailerPlaying, false, false));
        check("opening trailer stays always awake and never enters PiP",
            trailerOpening == PlaybackKind.TRAILER
                && p.awakeFor(trailerOpening, true, true, false) == Awake.ALWAYS
                && !p.canOfferPip(false, 34, true, true, trailerOpening, false, false));
        check("paused or hibernated trailer gets A_WHILE",
            trailerPaused == PlaybackKind.PAUSED && p.awakeFor(trailerPaused, true, true, false) == Awake.A_WHILE
                && trailerHibernated == PlaybackKind.PAUSED && p.awakeFor(trailerHibernated, true, true, false) == Awake.A_WHILE);
        check("ended trailer gets A_WHILE",
            trailerEnded == PlaybackKind.ENDED && p.awakeFor(trailerEnded, true, true, false) == Awake.A_WHILE);
        check("broken trailer gets A_WHILE",
            trailerBroken == PlaybackKind.ERROR && p.awakeFor(trailerBroken, true, true, false) == Awake.A_WHILE);
        check("media card never shows for a trailer in any state (playing, paused, opening, ended, broken)",
            m.stateOf(false, true, true, trailerPlaying, false, true) == CardState.GONE
                && m.stateOf(false, true, true, trailerPaused, false, true) == CardState.GONE
                && m.stateOf(false, true, true, trailerOpening, true, true) == CardState.GONE
                && m.stateOf(false, true, true, trailerEnded, false, true) == CardState.GONE
                && m.stateOf(false, true, true, trailerBroken, false, true) == CardState.GONE);
    }

    /** Looks every 250 ms from `from` to `to` at a film that stands at `place`. Returns the first help and when it came. */
    private static long[] standsStill(StillWatch watch, long from, long to, long place) {
        for (long now = from; now <= to; now += 250) {
            StillWatch.Help help = watch.look(now, place);
            if (help != StillWatch.Help.NONE) return new long[] {help.ordinal(), now};
        }
        return new long[] {StillWatch.Help.NONE.ordinal(), -1};
    }

    private static void testStillWatch() {
        long stepBack = StillWatch.Help.STEP_BACK.ordinal();
        long openAgain = StillWatch.Help.OPEN_AGAIN.ordinal();
        long giveUp = StillWatch.Help.GIVE_UP.ordinal();
        long none = StillWatch.Help.NONE.ordinal();

        StillWatch watch = new StillWatch(4000);
        boolean isQuiet = true;
        for (long now = 0; now < 120_000; now += 250) {
            if (watch.look(now, now) != StillWatch.Help.NONE) isQuiet = false;
        }
        check("a film that moves is left alone", isQuiet);
        check("a film that stands still for less than four seconds is left alone", standsStill(watch, 120_000, 123_750, 5000)[0] == none);

        watch = new StillWatch(4000);
        long[] first = standsStill(watch, 0, 20_000, 341_000);
        check("after four seconds it is helped with a small step back", first[0] == stepBack && first[1] == 4000);
        long[] second = standsStill(watch, first[1] + 250, 40_000, 340_700);
        check("still there: the file is opened again", second[0] == openAgain && second[1] == first[1] + 250 + 4000);
        long[] third = standsStill(watch, second[1] + 250, 60_000, 340_700);
        check("still there: it is broken", third[0] == giveUp);

        watch = new StillWatch(4000);
        long[] one = standsStill(watch, 0, 20_000, 1000);
        for (long now = one[1] + 250; now <= one[1] + 61_000; now += 250) watch.look(now, now);
        long[] later = standsStill(watch, one[1] + 62_000, one[1] + 90_000, 7);
        check("after a minute of playing the next time begins with the small step again", later[0] == stepBack);

        watch = new StillWatch(4000);
        for (long now = 0; now < 3750; now += 250) watch.look(now, 1000);
        watch.goesOn();
        check("a pause in between begins the count again", standsStill(watch, 60_000, 63_750, 1000)[0] == none);

        watch = new StillWatch(4000);
        watch.look(0, 1000);
        check("a phone that was busy for ten seconds has looked only twice", watch.look(10_000, 1000) == StillWatch.Help.NONE);

        watch = new StillWatch(4000);
        standsStill(watch, 0, 20_000, 1000);
        watch.startOver();
        check("another film starts with nothing against it", standsStill(watch, 30_000, 50_000, 1000)[0] == stepBack);

        check("a TV gets more time, its amplifier may be changing", StillWatch.TV_STILL_MS > StillWatch.PHONE_STILL_MS);
        check("a TV is not helped after four seconds", standsStill(new StillWatch(StillWatch.TV_STILL_MS), 0, 7_750, 1000)[0] == none);

        // Standing-still flag clears once the film advances on its own (Finding 12b)
        watch = new StillWatch(4000);
        check("not standing still initially", !watch.isStandingStill());
        long[] tripped = standsStill(watch, 0, 20_000, 100_000);
        check("standing still becomes true after STEP_BACK", tripped[0] == stepBack && watch.isStandingStill());
        watch.look(tripped[1] + 250, 100_000);
        check("standing still stays true while still stuck at the same place", watch.isStandingStill());
        watch.look(tripped[1] + 500, 100_250);
        check("standing still clears once position advances on its own", !watch.isStandingStill());
    }

    private static MainFilmState playingFilm(long posMs, long aheadMs, long durMs) {
        return new MainFilmState(true, true, false, false, false, posMs, aheadMs, durMs);
    }

    private static MainFilmState pausedFilm(long posMs, long aheadMs, long durMs) {
        return new MainFilmState(true, false, false, true, false, posMs, aheadMs, durMs);
    }

    private static MainFilmState bufferingFilm(long posMs, long aheadMs, long durMs) {
        return new MainFilmState(true, false, true, false, false, posMs, aheadMs, durMs);
    }

    private static MainFilmState brokenFilm(long posMs, boolean paused, long durMs) {
        return new MainFilmState(true, false, false, paused, true, posMs, 0L, durMs);
    }

    private static List<Long> keys(long... ms) {
        List<Long> out = new java.util.ArrayList<>();
        for (long one : ms) out.add(one);
        return out;
    }

    private static final String NEW_ONE = "https://c/v2.mkv";
    private static final long FILM_MS = 2L * 60L * 60L * 1000L;

    /** Loaded quietly from [startMs] up to [endMs], with clean starts at [keys]. */
    private static SwapCoordinator warmed(boolean isTv, long startMs, long endMs, List<Long> keys) {
        SwapCoordinator sc = new SwapCoordinator(isTv, false);
        MainFilmState film = playingFilm(startMs, 30_000L, FILM_MS);
        long id = ((SwapAction.StartPreload) sc.onWarm(1_000L, NEW_ONE, startMs, 0L, 0L, "https://c/v1.mkv", film))
            .getTarget().getSlotId();
        sc.onKeys(id, keys);
        sc.onPreloadProgress(2_000L, id, true, endMs, false, false, false, film);
        return sc;
    }

    private static SwapAction swapAt(SwapCoordinator sc, MainFilmState film) {
        return sc.onSwap(3_000L, NEW_ONE, film.getPositionMs(), false, true, 0L, 0L, film);
    }

    private static boolean takesOverAt(SwapAction action, long ms) {
        return action instanceof SwapAction.TakeOver && ((SwapAction.TakeOver) action).getPositionMs() == ms;
    }

    private static void testSwapBeginsAtACleanPicture() {
        SwapPlan sp = SwapPlan.INSTANCE;
        long mb = 1024L * 1024L;

        check("one look for every second of film: 6 Mbit/s", sp.checkEveryBytes(750_000L * 7_200L, FILM_MS) == 750_000);
        check("one look: never less than 256 KB", sp.checkEveryBytes(10_000L * 7_200L, FILM_MS) == 256 * 1024);
        check("one look: never more than 2 MB", sp.checkEveryBytes(9_000_000L * 7_200L, FILM_MS) == 2 * mb);
        check("one look: half a MB when nothing is known", sp.checkEveryBytes(0L, FILM_MS) == mb / 2 && sp.checkEveryBytes(5L, 0L) == mb / 2);

        check("phone: right behind a clean picture is here", sp.takesOverHere(200L, 9_000L, false));
        check("phone: halfway between two is here", sp.takesOverHere(5_000L, 5_000L, false));
        check("phone: nine seconds of work with a clean one in a second is there", !sp.takesOverHere(9_000L, 1_000L, false));
        check("phone: never lets somebody wait more than 3 s", sp.takesOverHere(60_000L, 3_001L, false));
        check("TV: more than halfway is there", !sp.takesOverHere(5_500L, 4_500L, true));
        check("TV: less than halfway is here", sp.takesOverHere(4_500L, 4_600L, true));
        check("TV: never lets somebody wait more than 5 s", sp.takesOverHere(60_000L, 5_001L, true));

        // Phone, 9 s after the last clean picture and 1 s before the next: the film goes on until there.
        SwapCoordinator sc = warmed(false, 100_000L, 120_000L, keys(98_000L, 108_000L, 118_000L));
        check("swap waits for the clean picture that comes in a second",
            swapAt(sc, playingFilm(107_000L, 30_000L, FILM_MS)) == SwapAction.None.INSTANCE && sc.isSwapping());
        check("swap still waits 201 ms before it",
            sc.onTick(3_700L, playingFilm(107_799L, 30_000L, FILM_MS)) == SwapAction.None.INSTANCE);
        check("swap begins exactly at the clean picture",
            takesOverAt(sc.onTick(3_800L, playingFilm(107_850L, 30_000L, FILM_MS)), 108_000L));

        sc = warmed(false, 100_000L, 120_000L, keys(98_000L, 108_000L, 118_000L));
        check("swap at once where the work is little on a phone",
            takesOverAt(swapAt(sc, playingFilm(103_000L, 30_000L, FILM_MS)), 103_000L));
        sc = warmed(true, 100_000L, 120_000L, keys(98_000L, 108_000L, 118_000L));
        check("the same second waits on a TV", swapAt(sc, playingFilm(103_500L, 30_000L, FILM_MS)) == SwapAction.None.INSTANCE);
        check("a look that comes just too late takes over right there",
            takesOverAt(sc.onTick(8_000L, playingFilm(108_120L, 30_000L, FILM_MS)), 108_120L));

        sc = warmed(false, 100_000L, 109_000L, keys(98_000L, 108_000L));
        swapAt(sc, playingFilm(107_000L, 30_000L, FILM_MS));
        check("no clean start without 1.5 s of film behind it",
            !(sc.onTick(3_800L, playingFilm(107_900L, 30_000L, FILM_MS)) instanceof SwapAction.TakeOver));

        sc = warmed(false, 100_000L, 120_000L, keys(98_000L, 108_000L, 118_000L));
        check("a film that is paused does not wait for anything",
            takesOverAt(swapAt(sc, pausedFilm(107_000L, 30_000L, FILM_MS)), 107_000L));
        sc = warmed(false, 100_000L, 120_000L, keys(98_000L, 108_000L, 118_000L));
        check("a film that stands still does not wait either",
            takesOverAt(swapAt(sc, brokenFilm(107_000L, false, FILM_MS)), 107_000L));
        sc = warmed(false, 100_000L, 120_000L, keys());
        check("without an index in the file: at once", takesOverAt(swapAt(sc, playingFilm(107_000L, 30_000L, FILM_MS)), 107_000L));
        sc = warmed(false, 100_000L, 120_000L, keys(98_000L));
        check("behind the last clean picture: at once", takesOverAt(swapAt(sc, playingFilm(107_000L, 30_000L, FILM_MS)), 107_000L));

        sc = warmed(false, 100_000L, 120_000L, keys(98_000L, 108_000L));
        sc.onKeys(99L, keys(1L));
        check("clean pictures of another version count for nothing",
            swapAt(sc, playingFilm(107_000L, 30_000L, FILM_MS)) == SwapAction.None.INSTANCE);

        // Loaded up to 0.8 s behind the film: go on with it instead of starting anew.
        sc = warmed(false, 100_000L, 105_600L, keys());
        check("what is loaded and just behind the film is kept",
            !(swapAt(sc, playingFilm(106_400L, 30_000L, FILM_MS)) instanceof SwapAction.StartPreload) && sc.isSwapping());
        sc = warmed(false, 100_000L, 103_300L, keys());
        check("what is loaded and more than 3 s behind starts anew",
            swapAt(sc, playingFilm(106_400L, 30_000L, FILM_MS)) instanceof SwapAction.StartPreload);
    }

    private static void testSwapPlanAndCoordinator() {
        SwapPlan sp = SwapPlan.INSTANCE;
        long mb = 1024L * 1024L;
        long twoHours = 2L * 60L * 60L * 1000L;

        // 1. Limits & policies
        check("warm phone cap is 24 MB", sp.maxWarmBytes(false, false) == 24L * mb);
        check("warm TV cap is 12 MB", sp.maxWarmBytes(true, false) == 12L * mb);
        check("warm low-RAM phone cap is 12 MB", sp.maxWarmBytes(false, true) == 12L * mb);
        check("warm low-RAM TV cap is 12 MB", sp.maxWarmBytes(true, true) == 12L * mb);
        check("warm buffer cap is 20 s", SwapPlan.WARM_MAX_BUFFER_MS == 20_000L);
        check("warm idle timeout is 2 min", SwapPlan.WARM_IDLE_MS == 120_000L);
        check("main ahead priority threshold is 8 s", SwapPlan.MAIN_MIN_AHEAD_MS == 8_000L);
        check("swap min buffer is 1.5 s", SwapPlan.SWAP_MIN_BUFFER_MS == 1_500L);
        check("swap timeout is 20 s", SwapPlan.SWAP_TIMEOUT_MS == 20_000L);

        // Live TV and trailers fall back to load
        check("normal film swaps seamlessly", !sp.shouldUseLoadInsteadOfSwap(false, false, false, false));
        check("live TV uses load", sp.shouldUseLoadInsteadOfSwap(true, false, false, false)
            && sp.shouldUseLoadInsteadOfSwap(false, false, true, false));
        check("trailer uses load", sp.shouldUseLoadInsteadOfSwap(false, true, false, false)
            && sp.shouldUseLoadInsteadOfSwap(false, false, false, true));

        // onTrimMemory & PiP
        check("UI_HIDDEN drops warm outside PiP, keeps warm inside PiP",
            sp.shouldDropWarmOnTrimMemory(SwapPlan.TRIM_MEMORY_UI_HIDDEN, false)
                && !sp.shouldDropWarmOnTrimMemory(SwapPlan.TRIM_MEMORY_UI_HIDDEN, true));
        check("RUNNING_LOW / CRITICAL / BACKGROUND / COMPLETE drop warm even in PiP",
            sp.shouldDropWarmOnTrimMemory(SwapPlan.TRIM_MEMORY_RUNNING_LOW, true)
                && sp.shouldDropWarmOnTrimMemory(SwapPlan.TRIM_MEMORY_RUNNING_CRITICAL, true)
                && sp.shouldDropWarmOnTrimMemory(SwapPlan.TRIM_MEMORY_BACKGROUND, false)
                && sp.shouldDropWarmOnTrimMemory(SwapPlan.TRIM_MEMORY_COMPLETE, true));
        check("RUNNING_MODERATE does not drop warm",
            !sp.shouldDropWarmOnTrimMemory(SwapPlan.TRIM_MEMORY_RUNNING_MODERATE, false));

        // Priority rule: what plays on screen always goes first (> 8 s ahead, or paused, or stands still)
        check("warm loads when playing has > 8 s ahead", sp.canWarmLoadNow(playingFilm(100_000L, 8_001L, twoHours)));
        check("warm pauses when playing has exactly 8 s ahead", !sp.canWarmLoadNow(playingFilm(100_000L, 8_000L, twoHours)));
        check("warm pauses when playing has < 8 s ahead", !sp.canWarmLoadNow(playingFilm(100_000L, 3_000L, twoHours)));
        check("warm pauses when buffering starved", !sp.canWarmLoadNow(bufferingFilm(100_000L, 1_000L, twoHours)));
        check("warm loads when paused with 0 s ahead", sp.canWarmLoadNow(pausedFilm(100_000L, 0L, twoHours)));
        check("warm loads when old film stands still or broke", sp.canWarmLoadNow(brokenFilm(100_000L, false, twoHours)));
        check("warm loads when nothing is on", sp.canWarmLoadNow(MainFilmState.Companion.getNONE()));

        // decideContinueLoading in WARM vs SWAP
        int phoneBuf = PlayPlan.INSTANCE.bufferBytes(512L * mb);
        int tv64Buf = PlayPlan.INSTANCE.bufferBytes(64L * mb);
        int tv128Buf = PlayPlan.INSTANCE.bufferBytes(128L * mb);
        MainFilmState healthy = playingFilm(100_000L, 15_000L, twoHours);
        MainFilmState thin = playingFilm(100_000L, 5_000L, twoHours);
        MainFilmState broken = brokenFilm(100_000L, false, twoHours);
        check("warm continues below 20 s and below byte cap",
            sp.decideContinueLoading(SwapPhase.WARM, 100_000L, 10_000L, 8L * mb, 0L, 0L, 24L * mb, phoneBuf, healthy)
                == SwapPlan.ContinueDecision.CONTINUE);
        check("warm continues during negative pre-roll before startPos",
            sp.decideContinueLoading(SwapPhase.WARM, 100_000L, -500L, 1L * mb, 0L, 0L, 12L * mb, tv128Buf, healthy)
                == SwapPlan.ContinueDecision.CONTINUE);
        check("warm pauses for priority when main drops <= 8 s",
            sp.decideContinueLoading(SwapPhase.WARM, 100_000L, 5_000L, 4L * mb, 0L, 0L, 24L * mb, phoneBuf, thin)
                == SwapPlan.ContinueDecision.PAUSE_FOR_PRIORITY);
        check("warm stops at 20 s cap",
            sp.decideContinueLoading(SwapPhase.WARM, 100_000L, 20_000L, 8L * mb, 0L, 0L, 24L * mb, phoneBuf, healthy)
                == SwapPlan.ContinueDecision.STOP_AT_LIMIT);
        check("warm stops at 24 MB phone cap",
            sp.decideContinueLoading(SwapPhase.WARM, 100_000L, 10_000L, 24L * mb, 0L, 0L, 24L * mb, phoneBuf, healthy)
                == SwapPlan.ContinueDecision.STOP_AT_LIMIT);
        check("warm stops at 12 MB TV cap",
            sp.decideContinueLoading(SwapPhase.WARM, 100_000L, 5_000L, 12L * mb, 0L, 0L, 12L * mb, tv128Buf, healthy)
                == SwapPlan.ContinueDecision.STOP_AT_LIMIT);
        check("warm falls back to bitrate byte estimate when allocator count is 0",
            sp.decideContinueLoading(SwapPhase.WARM, 100_000L, 5_000L, 0L, 18L * 1024L * mb, twoHours, 12L * mb, tv128Buf, healthy)
                == SwapPlan.ContinueDecision.STOP_AT_LIMIT);
        check("swap ignores 8 s priority gate and warm MB cap to reach >= 1.5 s within swap share",
            sp.decideContinueLoading(SwapPhase.SWAP, 100_000L, 1_000L, 30L * mb, 0L, 0L, 12L * mb, tv128Buf, thin)
                == SwapPlan.ContinueDecision.CONTINUE);
        check("swap stops once cushion beyond anchor is filled",
            sp.decideContinueLoading(SwapPhase.SWAP, 100_000L, 4_500L, 5L * mb, 0L, 0L, 12L * mb, tv128Buf, healthy)
                == SwapPlan.ContinueDecision.STOP_AT_LIMIT);

        // Swap memory share & TOO_HEAVY (Finding 6)
        check("swap gets half of bufferBytes while current film plays (64 MB TV, 128 MB TV, phone)",
            sp.maxSwapBytes(tv64Buf, healthy) == tv64Buf / 2L
                && sp.maxSwapBytes(tv128Buf, healthy) == tv128Buf / 2L
                && sp.maxSwapBytes(phoneBuf, healthy) == phoneBuf / 2L);
        check("swap may take all bufferBytes when current film broke, stands still, or is absent",
            sp.maxSwapBytes(tv64Buf, broken) == tv64Buf
                && sp.maxSwapBytes(tv128Buf, MainFilmState.Companion.getNONE()) == tv128Buf);
        check("swap fails immediately with TOO_HEAVY when share exceeded before 1.5 s (128 MB TV)",
            sp.decideContinueLoading(SwapPhase.SWAP, 100_000L, 1_000L, tv128Buf / 2L, 0L, 0L, 12L * mb, tv128Buf, healthy)
                == SwapPlan.ContinueDecision.TOO_HEAVY);
        check("swap fails immediately with TOO_HEAVY during heavy pre-roll (64 MB TV)",
            sp.decideContinueLoading(SwapPhase.SWAP, 100_000L, -500L, tv64Buf / 2L, 0L, 0L, 12L * mb, tv64Buf, healthy)
                == SwapPlan.ContinueDecision.TOO_HEAVY);
        check("swap with >= 1.5 s already buffered at byte share stops loading without TOO_HEAVY",
            sp.decideContinueLoading(SwapPhase.SWAP, 100_000L, 2_000L, tv128Buf / 2L, 0L, 0L, 12L * mb, tv128Buf, healthy)
                == SwapPlan.ContinueDecision.STOP_AT_LIMIT);
        check("broken old film lets swap continue past half-share up to full bufferBytes",
            sp.decideContinueLoading(SwapPhase.SWAP, 100_000L, 1_000L, tv128Buf / 2L + 4L * mb, 0L, 0L, 12L * mb, tv128Buf, broken)
                == SwapPlan.ContinueDecision.CONTINUE);
        check("even broken old film fails TOO_HEAVY if full bufferBytes is exceeded before 1.5 s",
            sp.decideContinueLoading(SwapPhase.SWAP, 100_000L, 1_000L, tv128Buf, 0L, 0L, 12L * mb, tv128Buf, broken)
                == SwapPlan.ContinueDecision.TOO_HEAVY);

        // Aim-ahead calculation
        check("cold playing swap aims 1.5 s ahead",
            sp.aimTargetMs(playingFilm(100_000L, 10_000L, twoHours), 0L) == 101_500L);
        check("cold playing swap clamps near film end",
            sp.aimTargetMs(playingFilm(119_200L, 800L, 120_000L), 0L) == 119_200L);
        check("paused swap targets current second directly",
            sp.aimTargetMs(pausedFilm(100_000L, 0L, twoHours), 0L) == 100_000L);
        check("broken/stalled swap targets current second directly",
            sp.aimTargetMs(brokenFilm(100_000L, false, twoHours), 0L) == 100_000L);
        check("swap with nothing on uses fallback startTime",
            sp.aimTargetMs(MainFilmState.Companion.getNONE(), 42_000L) == 42_000L);

        // 2. Warm lifecycle: priority pause/resume, move on uncovered second, URL change, 2 min expiry, null/background release
        SwapCoordinator sc = new SwapCoordinator(false, false);
        SwapAction w1 = sc.onWarm(1_000L, "https://c/v2.mkv", 100_000L, 0L, 0L, "https://c/v1.mkv", thin);
        check("warm starts deferred when playing film has <= 8 s ahead",
            w1 instanceof SwapAction.StartPreload
                && !((SwapAction.StartPreload) w1).getStartLoadingNow()
                && sc.isWarming());
        long w1Id = ((SwapAction.StartPreload) w1).getTarget().getSlotId();

        check("warm stays deferred while ahead <= 8 s",
            sc.onTick(2_000L, thin) == SwapAction.None.INSTANCE);
        SwapAction w1Resume = sc.onTick(3_000L, healthy);
        check("warm resumes once playing film has > 8 s ahead",
            w1Resume instanceof SwapAction.ResumePreload
                && ((SwapAction.ResumePreload) w1Resume).getSlotId() == w1Id);

        // Simulate warming [100s..115s], then calling warm for same URL at 105s (covered) vs 200s (not covered)
        sc.onPreloadProgress(4_000L, w1Id, true, 115_000L, false, false, false, healthy);
        check("warm same URL at covered second keeps slot and resets 2 min idle timer",
            sc.onWarm(100_000L, "https://c/v2.mkv", 105_000L, 0L, 0L, "https://c/v1.mkv", healthy) == SwapAction.None.INSTANCE);
        check("warm does not expire at original 121 s because timer was reset at 100 s",
            sc.onTick(130_000L, healthy) == SwapAction.None.INSTANCE && sc.isWarming());

        SwapAction wMoved = sc.onWarm(131_000L, "https://c/v2.mkv", 200_000L, 0L, 0L, "https://c/v1.mkv", healthy);
        check("warm same URL at uncovered second moves preload and releases old slot",
            wMoved instanceof SwapAction.StartPreload
                && Long.valueOf(w1Id).equals(((SwapAction.StartPreload) wMoved).getReleaseSlotId())
                && ((SwapAction.StartPreload) wMoved).getTarget().getStartMs() == 200_000L);
        long wMovedId = ((SwapAction.StartPreload) wMoved).getTarget().getSlotId();

        // Another URL replaces first warm slot
        SwapAction wOther = sc.onWarm(132_000L, "https://c/v3.mkv", 200_000L, 0L, 0L, "https://c/v1.mkv", healthy);
        check("warm another URL releases first slot",
            wOther instanceof SwapAction.StartPreload
                && Long.valueOf(wMovedId).equals(((SwapAction.StartPreload) wOther).getReleaseSlotId()));
        long wOtherId = ((SwapAction.StartPreload) wOther).getTarget().getSlotId();

        // 2-minute idle expiry
        check("warm still kept at 119.999 s idle",
            sc.onTick(132_000L + 119_999L, healthy) == SwapAction.None.INSTANCE && sc.isWarming());
        SwapAction wExpired = sc.onTick(132_000L + 120_000L, healthy);
        check("warm released after 2 minutes without use",
            wExpired instanceof SwapAction.ReleaseSlot
                && ((SwapAction.ReleaseSlot) wExpired).getSlotId() == wOtherId
                && sc.getPhase() == SwapPhase.IDLE);

        // warm(null) and warm error (quiet, no SwapFailed) and background drop
        SwapAction w4 = sc.onWarm(300_000L, "https://c/v2.mkv", 50_000L, 0L, 0L, "https://c/v1.mkv", healthy);
        long w4Id = ((SwapAction.StartPreload) w4).getTarget().getSlotId();
        SwapAction w4Null = sc.onWarm(301_000L, null, 0L, 0L, 0L, "https://c/v1.mkv", healthy);
        check("warm(null) releases warm slot quietly",
            w4Null instanceof SwapAction.ReleaseSlot && ((SwapAction.ReleaseSlot) w4Null).getSlotId() == w4Id);

        SwapAction w5 = sc.onWarm(302_000L, "https://c/v2.mkv", 50_000L, 0L, 0L, "https://c/v1.mkv", healthy);
        long w5Id = ((SwapAction.StartPreload) w5).getTarget().getSlotId();
        SwapAction w5Err = sc.onPreloadError(w5Id, "HTTP_404", "Not found");
        check("warm preload error releases quietly (no SwapFailed)",
            w5Err instanceof SwapAction.ReleaseSlot && ((SwapAction.ReleaseSlot) w5Err).getSlotId() == w5Id
                && sc.getPhase() == SwapPhase.IDLE);

        SwapAction w6 = sc.onWarm(303_000L, "https://c/v2.mkv", 50_000L, 0L, 0L, "https://c/v1.mkv", healthy);
        long w6Id = ((SwapAction.StartPreload) w6).getTarget().getSlotId();
        SwapAction w6Drop = sc.onDropWarm();
        check("background/onTrimMemory drops warm slot",
            w6Drop instanceof SwapAction.ReleaseSlot && ((SwapAction.ReleaseSlot) w6Drop).getSlotId() == w6Id);

        // 3. Warm hit -> instant swap takeover at current second!
        sc = new SwapCoordinator(false, false);
        SwapAction wh = sc.onWarm(1_000L, "https://c/v2.mkv", 100_000L, 0L, 0L, "https://c/v1.mkv", healthy);
        long whId = ((SwapAction.StartPreload) wh).getTarget().getSlotId();
        sc.onPreloadProgress(2_000L, whId, true, 118_000L, false, false, false, healthy);
        SwapAction whSwap = sc.onSwap(5_000L, "https://c/v2.mkv", 100_000L, false, true, 0L, 0L,
            playingFilm(104_200L, 12_000L, twoHours));
        check("swap on warm URL with >= 1.5 s ahead takes over IMMEDIATELY at current second",
            whSwap instanceof SwapAction.TakeOver
                && ((SwapAction.TakeOver) whSwap).getSlotId() == whId
                && ((SwapAction.TakeOver) whSwap).getPositionMs() == 104_200L
                && ((SwapAction.TakeOver) whSwap).getPreloadedStartMs() == 100_000L
                && ((SwapAction.TakeOver) whSwap).getPlayWhenReady()
                && sc.getPhase() == SwapPhase.IDLE);

        // Warm hit that hit TV 12 MB limit at only +1.0 s -> swap adopts and resumes loading past warm cap!
        sc = new SwapCoordinator(true, false);
        SwapAction wt = sc.onWarm(1_000L, "https://c/4k.mkv", 100_000L, 0L, 0L, "https://c/v1.mkv", healthy);
        long wtId = ((SwapAction.StartPreload) wt).getTarget().getSlotId();
        sc.onPreloadProgress(2_000L, wtId, true, 101_000L, false, false, true, healthy);
        SwapAction wtSwap = sc.onSwap(3_000L, "https://c/4k.mkv", 100_000L, false, true, 0L, 0L,
            playingFilm(100_200L, 12_000L, twoHours));
        check("swap adopts warm slot capped at 12 MB and resumes loading to reach 1.5 s",
            wtSwap instanceof SwapAction.ResumePreload && ((SwapAction.ResumePreload) wtSwap).getSlotId() == wtId
                && sc.isSwapping());
        SwapAction wtDone = sc.onPreloadProgress(3_500L, wtId, true, 102_200L, false, false, false,
            playingFilm(100_700L, 12_000L, twoHours));
        check("adopted warm slot takes over as soon as >= 1.5 s ahead of current second",
            wtDone instanceof SwapAction.TakeOver && ((SwapAction.TakeOver) wtDone).getPositionMs() == 100_700L);

        // 4. Cold swap on playing film: aims 1.5 s ahead, waits until within 200 ms, takes over cleanly
        sc = new SwapCoordinator(false, false);
        SwapAction cs = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L,
            playingFilm(100_000L, 12_000L, twoHours));
        check("cold playing swap aims 1.5 s ahead",
            cs instanceof SwapAction.StartPreload && ((SwapAction.StartPreload) cs).getTarget().getStartMs() == 101_500L);
        long csId = ((SwapAction.StartPreload) cs).getTarget().getSlotId();

        // Fast network finishes buffering at +400 ms (film at 100.4 s -> still 1.1 s before aim point -> wait!)
        check("cold swap waits while film is still > 200 ms before aim point",
            sc.onPreloadProgress(10_400L, csId, true, 104_500L, false, false, false,
                playingFilm(100_400L, 12_000L, twoHours)) == SwapAction.None.INSTANCE);
        check("cold swap still waits at 201 ms before aim point",
            sc.onTick(11_299L, playingFilm(101_299L, 12_000L, twoHours)) == SwapAction.None.INSTANCE);
        SwapAction csTake = sc.onTick(11_300L, playingFilm(101_300L, 12_000L, twoHours));
        check("cold swap takes over at aim point once within 200 ms (<= +300 ms contract limit)",
            csTake instanceof SwapAction.TakeOver
                && ((SwapAction.TakeOver) csTake).getPositionMs() == 101_500L
                && ((SwapAction.TakeOver) csTake).getPreloadedStartMs() == 101_500L
                && ((SwapAction.TakeOver) csTake).getPlayWhenReady());

        // 5. Cold swap where network is slower and playing film passes aim point -> takes over at live position
        sc = new SwapCoordinator(false, false);
        SwapAction sl = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L,
            playingFilm(100_000L, 12_000L, twoHours));
        long slId = ((SwapAction.StartPreload) sl).getTarget().getSlotId();
        check("slow swap does not take over when bufferedEnd - livePos < 1.5 s",
            sc.onPreloadProgress(13_000L, slId, true, 104_200L, false, false, false,
                playingFilm(103_000L, 10_000L, twoHours)) == SwapAction.None.INSTANCE);
        SwapAction slTake = sc.onPreloadProgress(13_500L, slId, true, 105_100L, false, false, false,
            playingFilm(103_500L, 10_000L, twoHours));
        check("slow swap takes over at live position once >= 1.5 s ahead of live position",
            slTake instanceof SwapAction.TakeOver
                && ((SwapAction.TakeOver) slTake).getPositionMs() == 103_500L
                && ((SwapAction.TakeOver) slTake).getPreloadedStartMs() == 101_500L);

        // 6. Paused swap: changes at once, stays paused (ignores autoplay=true)
        sc = new SwapCoordinator(false, false);
        SwapAction ps = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L,
            pausedFilm(50_000L, 0L, twoHours));
        check("paused swap targets exact paused second",
            ps instanceof SwapAction.StartPreload && ((SwapAction.StartPreload) ps).getTarget().getStartMs() == 50_000L);
        long psId = ((SwapAction.StartPreload) ps).getTarget().getSlotId();
        SwapAction psTake = sc.onPreloadProgress(10_600L, psId, true, 51_500L, false, false, false,
            pausedFilm(50_000L, 0L, twoHours));
        check("paused swap takes over at >= 1.5 s and stays paused (playWhenReady=false)",
            psTake instanceof SwapAction.TakeOver
                && ((SwapAction.TakeOver) psTake).getPositionMs() == 50_000L
                && !((SwapAction.TakeOver) psTake).getPlayWhenReady());

        // User pauses mid-swap while aimed 1.5 s ahead -> re-aims to paused position
        sc = new SwapCoordinator(false, false);
        SwapAction midP = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L,
            playingFilm(50_000L, 10_000L, twoHours));
        long midPId = ((SwapAction.StartPreload) midP).getTarget().getSlotId();
        SwapAction midReaim = sc.onTick(10_300L, pausedFilm(50_300L, 10_000L, twoHours));
        check("pausing while aimed > 300 ms ahead re-aims to paused position",
            midReaim instanceof SwapAction.StartPreload
                && Long.valueOf(midPId).equals(((SwapAction.StartPreload) midReaim).getReleaseSlotId())
                && ((SwapAction.StartPreload) midReaim).getTarget().getStartMs() == 50_300L);

        // 7. Near end of file (loadedToEnd == true): takes over even with < 1.5 s left
        sc = new SwapCoordinator(false, false);
        SwapAction eof = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L,
            pausedFilm(119_500L, 0L, 120_000L));
        long eofId = ((SwapAction.StartPreload) eof).getTarget().getSlotId();
        SwapAction eofTake = sc.onPreloadProgress(10_400L, eofId, true, 120_000L, true, false, false,
            pausedFilm(119_500L, 0L, 120_000L));
        check("swap near EOF takes over as soon as loadedToEnd even with < 1.5 s left",
            eofTake instanceof SwapAction.TakeOver && ((SwapAction.TakeOver) eofTake).getPositionMs() == 119_500L);

        // 8. Swap timeout (20 s) & preload error -> SwapFailed, old film untouched
        sc = new SwapCoordinator(false, false);
        SwapAction to = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L, healthy);
        long toId = ((SwapAction.StartPreload) to).getTarget().getSlotId();
        check("swap not timed out at 19.999 s",
            sc.onTick(29_999L, healthy) == SwapAction.None.INSTANCE && sc.isSwapping());
        SwapAction toFail = sc.onTick(30_000L, healthy);
        check("swap times out at 20 s with SWAP_TIMEOUT and no deferred old error",
            toFail instanceof SwapAction.SwapFailed
                && "SWAP_TIMEOUT".equals(((SwapAction.SwapFailed) toFail).getCode())
                && Long.valueOf(toId).equals(((SwapAction.SwapFailed) toFail).getReleaseSlotId())
                && ((SwapAction.SwapFailed) toFail).getDeferredOldErrorCode() == null
                && sc.getPhase() == SwapPhase.IDLE);

        // Preload error during swap -> SwapFailed immediately
        sc = new SwapCoordinator(false, false);
        SwapAction er = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L, healthy);
        long erId = ((SwapAction.StartPreload) er).getTarget().getSlotId();
        SwapAction erFail = sc.onPreloadError(erId, "HTTP_500", "Server error");
        check("preload error during swap emits SwapFailed with error code",
            erFail instanceof SwapAction.SwapFailed && "HTTP_500".equals(((SwapAction.SwapFailed) erFail).getCode()));

        // 9. Old film breaks or stands still during swap -> re-aims & takes over ASAP; if swap fails, reports deferred old error
        sc = new SwapCoordinator(false, false);
        SwapAction ob = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L,
            playingFilm(100_000L, 12_000L, twoHours));
        long obId = ((SwapAction.StartPreload) ob).getTarget().getSlotId();
        SwapAction obErr = sc.onOldFilmError(10_200L, "IO_BAD_HTTP_STATUS", "Old broke",
            playingFilm(100_200L, 0L, twoHours));
        check("old film error while aimed ahead re-aims to frozen position without emitting error",
            obErr instanceof SwapAction.StartPreload
                && Long.valueOf(obId).equals(((SwapAction.StartPreload) obErr).getReleaseSlotId())
                && ((SwapAction.StartPreload) obErr).getTarget().getStartMs() == 100_200L);
        long obNewId = ((SwapAction.StartPreload) obErr).getTarget().getSlotId();
        SwapAction obFail = sc.onPreloadError(obNewId, "HTTP_404", "New missing");
        check("if swap fails AFTER old film broke, deferred old error is surfaced",
            obFail instanceof SwapAction.SwapFailed
                && "HTTP_404".equals(((SwapAction.SwapFailed) obFail).getCode())
                && "IO_BAD_HTTP_STATUS".equals(((SwapAction.SwapFailed) obFail).getDeferredOldErrorCode()));

        // Old film stands still while new version is already warm & ready -> takes over immediately
        sc = new SwapCoordinator(false, false);
        SwapAction os = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L,
            playingFilm(100_000L, 12_000L, twoHours));
        long osId = ((SwapAction.StartPreload) os).getTarget().getSlotId();
        sc.onPreloadProgress(10_500L, osId, true, 104_000L, false, false, false,
            playingFilm(100_500L, 12_000L, twoHours));
        // Film reaches 101.25 s (within 300 ms of 101.5 s) and StillWatch trips -> immediate takeover!
        SwapAction osTake = sc.onOldFilmStill(11_250L, false, playingFilm(101_250L, 12_000L, twoHours));
        check("old film standing still near ready aim point triggers immediate takeover",
            osTake instanceof SwapAction.TakeOver && ((SwapAction.TakeOver) osTake).getPositionMs() == 101_500L);

        // 10. Interruptions: second swap, load, stop
        // Second swap before first finishes: first gives no event, stale callbacks ignored, second gets fresh 20 s deadline
        sc = new SwapCoordinator(false, false);
        SwapAction s1 = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L, healthy);
        long s1Id = ((SwapAction.StartPreload) s1).getTarget().getSlotId();
        SwapAction s2 = sc.onSwap(25_000L, "https://c/v3.mkv", 0L, false, true, 0L, 0L, healthy);
        check("second swap cancels first silently and starts new preload",
            s2 instanceof SwapAction.StartPreload
                && Long.valueOf(s1Id).equals(((SwapAction.StartPreload) s2).getReleaseSlotId())
                && "https://c/v3.mkv".equals(((SwapAction.StartPreload) s2).getTarget().getUrl()));
        long s2Id = ((SwapAction.StartPreload) s2).getTarget().getSlotId();
        check("stale error from first swap is ignored",
            sc.onPreloadError(s1Id, "HTTP_404", "Old swap") == SwapAction.None.INSTANCE && sc.isSwapping());
        check("second swap has fresh 20 s deadline (not timed out at t=31 s)",
            sc.onTick(31_000L, healthy) == SwapAction.None.INSTANCE && sc.isSwapping());
        check("second swap times out at t=45 s (25 s + 20 s)",
            sc.onTick(45_000L, healthy) instanceof SwapAction.SwapFailed);
        check("stale progress after timeout is ignored",
            sc.onPreloadProgress(46_000L, s2Id, true, 200_000L, false, false, false, healthy) == SwapAction.None.INSTANCE);

        // load of warm address reuses what is loaded; load of another address releases & cancels swap silently
        sc = new SwapCoordinator(false, false);
        SwapAction lw = sc.onWarm(1_000L, "https://c/v2.mkv", 100_000L, 0L, 0L, "https://c/v1.mkv", healthy);
        long lwId = ((SwapAction.StartPreload) lw).getTarget().getSlotId();
        sc.onPreloadProgress(2_000L, lwId, true, 115_000L, false, false, false, healthy);
        LoadReuseDecision reuseHit = sc.onLoad("https://c/v2.mkv", 105_000L, false);
        check("load of warm address inside buffered window reuses preloaded slot",
            reuseHit instanceof LoadReuseDecision.Reuse
                && ((LoadReuseDecision.Reuse) reuseHit).getSlotId() == lwId
                && ((LoadReuseDecision.Reuse) reuseHit).getPreloadedStartMs() == 100_000L
                && ((LoadReuseDecision.Reuse) reuseHit).getStartMs() == 105_000L
                && sc.getPhase() == SwapPhase.IDLE);

        SwapAction lSwap = sc.onSwap(5_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L, healthy);
        long lSwapId = ((SwapAction.StartPreload) lSwap).getTarget().getSlotId();
        LoadReuseDecision loadOther = sc.onLoad("https://c/v9.mkv", 0L, false);
        check("load of another address cancels swap silently and releases slot",
            loadOther instanceof LoadReuseDecision.ReleaseAndFresh
                && ((LoadReuseDecision.ReleaseAndFresh) loadOther).getReleaseSlotId() == lSwapId
                && sc.getPhase() == SwapPhase.IDLE);

        // stop in between cancels swap silently
        SwapAction stSwap = sc.onSwap(5_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L, healthy);
        long stSwapId = ((SwapAction.StartPreload) stSwap).getTarget().getSlotId();
        SwapAction cancelled = sc.onCancel();
        check("stop in between cancels swap silently without SwapFailed",
            cancelled instanceof SwapAction.ReleaseSlot
                && ((SwapAction.ReleaseSlot) cancelled).getSlotId() == stSwapId
                && sc.getPhase() == SwapPhase.IDLE);

        // Swap with nothing playing uses fallback startTime & autoplay=false
        sc = new SwapCoordinator(false, false);
        SwapAction emptySwap = sc.onSwap(1_000L, "https://c/v2.mkv", 33_000L, false, false, 0L, 0L,
            MainFilmState.Companion.getNONE());
        long emptyId = ((SwapAction.StartPreload) emptySwap).getTarget().getSlotId();
        SwapAction emptyTake = sc.onPreloadProgress(1_500L, emptyId, true, 35_000L, false, false, false,
            MainFilmState.Companion.getNONE());
        check("swap when nothing is on takes over at fallback startTime respecting autoplay",
            emptyTake instanceof SwapAction.TakeOver
                && ((SwapAction.TakeOver) emptyTake).getPositionMs() == 33_000L
                && !((SwapAction.TakeOver) emptyTake).getPlayWhenReady());

        // Seeking backwards/forwards far during swap re-aims while preserving original 20 s deadline
        sc = new SwapCoordinator(false, false);
        SwapAction seekSwap = sc.onSwap(10_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L,
            playingFilm(100_000L, 12_000L, twoHours));
        long seekId1 = ((SwapAction.StartPreload) seekSwap).getTarget().getSlotId();
        SwapAction reaimBack = sc.onTick(15_000L, playingFilm(40_000L, 12_000L, twoHours));
        check("seeking backwards far during swap re-aims to new position + 1.5 s",
            reaimBack instanceof SwapAction.StartPreload
                && Long.valueOf(seekId1).equals(((SwapAction.StartPreload) reaimBack).getReleaseSlotId())
                && ((SwapAction.StartPreload) reaimBack).getTarget().getStartMs() == 41_500L);
        check("re-aim keeps original 20 s swap deadline (times out at t=30 s)",
            sc.onTick(30_000L, playingFilm(40_000L, 12_000L, twoHours)) instanceof SwapAction.SwapFailed);

        // 11. Leaving the app during a swap vs entering PiP (Finding 2)
        sc = new SwapCoordinator(false, false);
        SwapAction bgSwap = sc.onSwap(1_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L,
            MainFilmState.Companion.getNONE());
        long bgSwapId = ((SwapAction.StartPreload) bgSwap).getTarget().getSlotId();
        check("onDropWarm (entering PiP) keeps a running swap alive",
            sc.onDropWarm() == SwapAction.None.INSTANCE && sc.isSwapping());
        SwapAction left = sc.onHostStopped();
        check("onHostStopped fails running swap with LEFT_APP and releases slot",
            left instanceof SwapAction.SwapFailed
                && "LEFT_APP".equals(((SwapAction.SwapFailed) left).getCode())
                && Long.valueOf(bgSwapId).equals(((SwapAction.SwapFailed) left).getReleaseSlotId())
                && sc.getPhase() == SwapPhase.IDLE);
        check("after onHostStopped nothing takes over when stale progress arrives (even with autoplay=true and no film)",
            sc.onPreloadProgress(1_500L, bgSwapId, true, 10_000L, true, false, false,
                MainFilmState.Companion.getNONE()) == SwapAction.None.INSTANCE);

        // onHostStopped during swap after old film broke surfaces deferred old error; during warm drops quietly
        sc = new SwapCoordinator(false, false);
        SwapAction bgBrokenSwap = sc.onSwap(1_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L, healthy);
        long bgBrokenId = ((SwapAction.StartPreload) bgBrokenSwap).getTarget().getSlotId();
        SwapAction reaimed = sc.onOldFilmError(1_200L, "IO_BAD_HTTP_STATUS", "Old broke", healthy);
        long reaimedId = ((SwapAction.StartPreload) reaimed).getTarget().getSlotId();
        SwapAction leftWithErr = sc.onHostStopped();
        check("onHostStopped surfaces deferred old error alongside LEFT_APP",
            leftWithErr instanceof SwapAction.SwapFailed
                && "LEFT_APP".equals(((SwapAction.SwapFailed) leftWithErr).getCode())
                && Long.valueOf(reaimedId).equals(((SwapAction.SwapFailed) leftWithErr).getReleaseSlotId())
                && "IO_BAD_HTTP_STATUS".equals(((SwapAction.SwapFailed) leftWithErr).getDeferredOldErrorCode())
                && bgBrokenId != reaimedId);
        SwapAction bgWarm = sc.onWarm(2_000L, "https://c/v2.mkv", 50_000L, 0L, 0L, "https://c/v1.mkv", healthy);
        long bgWarmId = ((SwapAction.StartPreload) bgWarm).getTarget().getSlotId();
        SwapAction leftWarm = sc.onHostStopped();
        check("onHostStopped during warm releases quietly without SwapFailed",
            leftWarm instanceof SwapAction.ReleaseSlot
                && ((SwapAction.ReleaseSlot) leftWarm).getSlotId() == bgWarmId);

        // 12. Old film ending during a swap, and ended film never auto-playing (Finding 5)
        sc = new SwapCoordinator(false, false);
        SwapAction endSwap = sc.onSwap(1_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L,
            playingFilm(118_000L, 2_000L, 120_000L));
        long endSwapId = ((SwapAction.StartPreload) endSwap).getTarget().getSlotId();
        SwapAction endFailed = sc.onOldFilmEnded();
        check("old film ending during swap emits SwapFailed (FILM_ENDED) and cancels slot",
            endFailed instanceof SwapAction.SwapFailed
                && "FILM_ENDED".equals(((SwapAction.SwapFailed) endFailed).getCode())
                && Long.valueOf(endSwapId).equals(((SwapAction.SwapFailed) endFailed).getReleaseSlotId())
                && sc.getPhase() == SwapPhase.IDLE);
        check("loaded-to-end preload after old film ended never takes over",
            sc.onPreloadProgress(2_000L, endSwapId, true, 125_000L, true, false, false,
                new MainFilmState(true, false, false, true, true, 120_000L, 0L, 120_000L, true))
                == SwapAction.None.INSTANCE);
        // Even if ExoPlayer still reports playWhenReady=true (isPaused=false) in STATE_ENDED, isEnded=true keeps it paused
        MainFilmState endedWithPlayWhenReady = new MainFilmState(true, false, false, false, true, 120_000L, 0L, 120_000L, true);
        sc = new SwapCoordinator(false, false);
        SwapAction afterEndSwap = sc.onSwap(1_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L, endedWithPlayWhenReady);
        long afterEndId = ((SwapAction.StartPreload) afterEndSwap).getTarget().getSlotId();
        SwapAction afterEndTake = sc.onPreloadProgress(1_500L, afterEndId, true, 125_000L, true, false, false, endedWithPlayWhenReady);
        check("an ended film never starts by itself on takeover",
            afterEndTake instanceof SwapAction.TakeOver
                && !((SwapAction.TakeOver) afterEndTake).getPlayWhenReady());

        // 13. Early-rejected second swap cancels first swap and surfaces deferred error (Finding 11)
        sc = new SwapCoordinator(false, false);
        SwapAction firstSwap = sc.onSwap(1_000L, "https://c/v2.mkv", 0L, false, true, 0L, 0L, healthy);
        long firstId = ((SwapAction.StartPreload) firstSwap).getTarget().getSlotId();
        SwapAction firstReaim = sc.onOldFilmError(1_100L, "IO_ERROR", "Old died", healthy);
        long firstReaimId = ((SwapAction.StartPreload) firstReaim).getTarget().getSlotId();
        SwapAction rejected = sc.onSwapRejected("KEPT_GONE", "Kept file is missing");
        check("early-rejected swap cancels prior swap slot and surfaces deferred old error",
            rejected instanceof SwapAction.SwapFailed
                && "KEPT_GONE".equals(((SwapAction.SwapFailed) rejected).getCode())
                && Long.valueOf(firstReaimId).equals(((SwapAction.SwapFailed) rejected).getReleaseSlotId())
                && "IO_ERROR".equals(((SwapAction.SwapFailed) rejected).getDeferredOldErrorCode())
                && sc.getPhase() == SwapPhase.IDLE
                && firstId != firstReaimId);
        check("abandoned first swap gives no takeover or second swapfailed after early reject",
            sc.onPreloadProgress(1_500L, firstReaimId, true, 200_000L, true, false, false, healthy)
                == SwapAction.None.INSTANCE
                && sc.onPreloadError(firstReaimId, "HTTP_500", "Late error") == SwapAction.None.INSTANCE);

        // 14. Deferred STOOD_STILL stops ExoPlayer (Finding 12a)
        check("STOOD_STILL deferred error requests stopping ExoPlayer, other codes do not",
            sp.shouldStopPlayerOnDeferredError("STOOD_STILL")
                && !sp.shouldStopPlayerOnDeferredError("IO_ERROR")
                && !sp.shouldStopPlayerOnDeferredError(null));
    }

    private static void deleteTree(File f) {
        if (f == null || !f.exists()) return;
        if (f.isDirectory()) {
            File[] kids = f.listFiles();
            if (kids != null) {
                for (File k : kids) deleteTree(k);
            }
        }
        f.delete();
    }

    @SuppressWarnings("unchecked")
    private static void testKeepJsonAndStore() throws Exception {
        // 1. Pure-Kotlin JSON parser/writer roundtrip & JS-safe escaping
        String sample = "{\"k\":\"a\\nb\\u00e9\",\"big\":1798600000000,\"ok\":true,\"no\":null,\"arr\":[1,2.5,{\"x\":\"y\"}]}";
        Map<String, Object> parsed = KeepJson.INSTANCE.parseObjectOrNull(sample);
        check("KeepJson parses object with longs, bools, nulls, nested arrays",
            parsed != null
                && "a\nb\u00e9".equals(parsed.get("k"))
                && Long.valueOf(1798600000000L).equals(parsed.get("big"))
                && Boolean.TRUE.equals(parsed.get("ok"))
                && parsed.containsKey("no") && parsed.get("no") == null);
        String lsEscaped = KeepJson.INSTANCE.stringify("a\u2028b\u2029c");
        check("KeepJson escapes U+2028 and U+2029 for safe evaluateJavascript",
            "\"a\\u2028b\\u2029c\"".equals(lsEscaped));
        check("KeepJson rejects trailing garbage", KeepJson.INSTANCE.parseObjectOrNull("{\"a\":1} trailing") == null);

        // 2. keep(json) parsing & URL security rules
        String serverHttp = "http://10.0.2.2:8080";
        String validReqJson = "{"
            + "\"key\":\"series-1411:1:3\","
            + "\"url\":\"https://media.example/secret/token123/Harbour%20Lights%20S01E03.mkv\","
            + "\"bytes\":1500000000,"
            + "\"file\":\"file-99\","
            + "\"title\":\"Harbour Lights\","
            + "\"line\":\"S1 E3 · Low Tide\","
            + "\"picture\":\"/api/img/poster.jpg\","
            + "\"wide\":\"https://img.example.net/wide.jpg\","
            + "\"length_ms\":2800000,"
            + "\"parts\":[{\"name\":\"intro\",\"start\":0}],"
            + "\"words\":[{\"language\":\"nl\",\"label\":\"Nederlands\",\"url\":\"/api/sub/1\",\"headers\":{\"Authorization\":\"Bearer secret\",\"Host\":\"evil.example\"}}],"
            + "\"info\":{\"profile\":\"alice\",\"year\":2022,\"genres\":[\"Drama\"]}"
            + "}";
        KeepRequest req = KeptStore.INSTANCE.parseKeepRequest(validReqJson, serverHttp);
        check("parseKeepRequest accepts https URL and preserves info/words/parts",
            req != null
                && "series-1411:1:3".equals(req.getKey())
                && "file-99".equals(req.getFile())
                && req.getBytes() == 1_500_000_000L
                && req.getWords().size() == 1
                && "Bearer secret".equals(req.getWords().get(0).getHeaders().get("Authorization"))
                && !req.getWords().get(0).getHeaders().containsKey("Host")
                && "alice".equals(req.getInfo().get("profile")));

        String httpSameOrigin = "{\"key\":\"movie-1\",\"url\":\"http://10.0.2.2:8080/test.mkv\",\"file\":\"f1\"}";
        check("parseKeepRequest accepts http URL on configured server origin",
            KeptStore.INSTANCE.parseKeepRequest(httpSameOrigin, serverHttp) != null);
        String httpForeign = "{\"key\":\"movie-2\",\"url\":\"http://other.example.org/test.mkv\",\"file\":\"f2\"}";
        check("parseKeepRequest rejects http URL on foreign host",
            KeptStore.INSTANCE.parseKeepRequest(httpForeign, serverHttp) == null);
        String fileScheme = "{\"key\":\"movie-3\",\"url\":\"file:///etc/passwd\",\"file\":\"f3\"}";
        check("parseKeepRequest rejects file:// URL",
            KeptStore.INSTANCE.parseKeepRequest(fileScheme, serverHttp) == null);

        // 3. kept.json atomic write + recovery when ONE line is corrupted
        File tmpDir = Files.createTempDirectory("couch-kept-test").toFile();
        try {
            File keptFile = new File(tmpDir, "kept.json");
            Map<String, Object> info1 = new LinkedHashMap<>();
            info1.put("profile", "alice");
            info1.put("year", 2021L);
            KeptRecord r1 = new KeptRecord(
                "movie-603", "f1", KeepState.DONE, "https://media.example/tok1/lantern.mkv",
                2_000_000_000L, 2_000_000_000L, 1_798_600_000_000L, false,
                "The Lantern Maker", "2021", 8_160_000L, null, info1,
                "content://media/external_primary/video/media/42", "The Lantern Maker (2021).mkv", "video/x-matroska",
                null, null, Collections.emptyList(), true,
                "movie-603-11223344.jpg", "movie-603-11223344.wide.jpg",
                Collections.singletonList(new KeptLocalWord("nl", "Nederlands", "movie-603-11223344.nl.vtt"))
            );
            KeptRecord r2 = new KeptRecord(
                "series-1411:1:3", "f2", KeepState.WAITING, "https://media.example/tok2/ep.mkv",
                600_000_000L, 67_108_864L, 1_798_600_001_000L, true,
                "Harbour Lights", "S1 E3", 2_600_000L, null, Collections.singletonMap("profile", "bob"),
                "content://media/external_primary/video/media/43", "Harbour Lights S01E03.mkv", "video/x-matroska",
                null, null, Collections.emptyList(), true,
                null, null, Collections.emptyList()
            );
            KeptRecord r3 = new KeptRecord(
                "movie-777", "f3", KeepState.WIFI, "https://media.example/tok3/film.mp4",
                900_000_000L, 0L, 1_798_600_002_000L, false,
                "Film 3", "2020", 0L, null, Collections.emptyMap(),
                null, null, null, null, null, Collections.emptyList(), true,
                null, null, Collections.emptyList()
            );

            KeptStore.INSTANCE.writeFile(keptFile, Arrays.asList(r1, r2, r3));
            check("kept.json written whole and temp file cleaned up",
                keptFile.isFile() && !new File(tmpDir, "kept.json.tmp").exists());

            // Verify valid JSON array on disk AND lossless reload
            String onDisk = Files.readString(keptFile.toPath(), StandardCharsets.UTF_8);
            Object wholeParsed = KeepJson.INSTANCE.parse(onDisk);
            check("kept.json on disk is valid JSON array of 3 entries",
                wholeParsed instanceof List && ((List<?>) wholeParsed).size() == 3);

            List<KeptRecord> reloaded = KeptStore.INSTANCE.readFile(keptFile);
            check("readFile roundtrips all 3 records cleanly",
                reloaded.size() == 3
                    && "movie-603".equals(reloaded.get(0).getKey())
                    && reloaded.get(0).getState() == KeepState.DONE
                    && reloaded.get(1).getAllowMetered()
                    && reloaded.get(1).getGot() == 67_108_864L
                    && reloaded.get(2).getState() == KeepState.WIFI);

            // Corrupt the middle line (r2) and confirm r1 and r3 are still recovered!
            String[] lines = onDisk.split("\n");
            StringBuilder broken = new StringBuilder();
            for (int i = 0; i < lines.length; i++) {
                if (lines[i].contains("series-1411:1:3")) {
                    broken.append("{\"key\":\"series-1411:1:3\",\"BROKEN_TRUNCATED_LINE");
                } else {
                    broken.append(lines[i]);
                }
                broken.append('\n');
            }
            Files.writeString(keptFile.toPath(), broken.toString(), StandardCharsets.UTF_8);
            List<KeptRecord> recovered = KeptStore.INSTANCE.readFile(keptFile);
            check("one broken line in kept.json never loses the other records",
                recovered.size() == 2
                    && "movie-603".equals(recovered.get(0).getKey())
                    && "movie-777".equals(recovered.get(1).getKey()));

            // Verify public wire JSON omits secret URLs/headers/media_uri and exposes /kept/<name>
            String wireJson = KeptStore.INSTANCE.toWireJson(r1, null);
            check("wire JSON never leaks secret download URL or media_uri",
                !wireJson.contains("media.example")
                    && !wireJson.contains("tok1")
                    && !wireJson.contains("content://media"));
            Map<String, Object> wireObj = KeepJson.INSTANCE.parseObjectOrNull(wireJson);
            check("wire JSON exposes contract fields and /kept/<name> paths",
                wireObj != null
                    && "movie-603".equals(wireObj.get("key"))
                    && "done".equals(wireObj.get("state"))
                    && "/kept/movie-603-11223344.jpg".equals(wireObj.get("picture"))
                    && "/kept/movie-603-11223344.wide.jpg".equals(wireObj.get("wide"))
                    && wireObj.get("words") instanceof List
                    && ((List<?>) wireObj.get("words")).size() == 1);
        } finally {
            deleteTree(tmpDir);
        }
    }

    private static void testKeepStatesPiecesRetriesConcurrencyAndRoom() {
        KeepPlan kp = KeepPlan.INSTANCE;
        long mb = 1024L * 1024L;
        long gb = 1024L * mb;

        // 1. State transition table
        check("WAITING -> COMING/WIFI/FULL/ADDRESS/FAILED allowed, WAITING -> DONE refused",
            kp.canTransition(KeepState.WAITING, KeepState.COMING)
                && kp.canTransition(KeepState.WAITING, KeepState.WIFI)
                && kp.canTransition(KeepState.WAITING, KeepState.FULL)
                && !kp.canTransition(KeepState.WAITING, KeepState.DONE));
        check("WIFI -> WAITING allowed on Wi-Fi or keepNow; WIFI -> DONE refused",
            kp.canTransition(KeepState.WIFI, KeepState.WAITING)
                && !kp.canTransition(KeepState.WIFI, KeepState.DONE));
        check("COMING -> DONE/WAITING/WIFI/ADDRESS/FULL/FAILED all allowed",
            kp.canTransition(KeepState.COMING, KeepState.DONE)
                && kp.canTransition(KeepState.COMING, KeepState.WAITING)
                && kp.canTransition(KeepState.COMING, KeepState.WIFI)
                && kp.canTransition(KeepState.COMING, KeepState.ADDRESS)
                && kp.canTransition(KeepState.COMING, KeepState.FULL)
                && kp.canTransition(KeepState.COMING, KeepState.FAILED));
        check("ADDRESS/FULL/FAILED can resume to WAITING or WIFI",
            kp.canTransition(KeepState.ADDRESS, KeepState.WAITING)
                && kp.canTransition(KeepState.FULL, KeepState.WAITING)
                && kp.canTransition(KeepState.FAILED, KeepState.WAITING));
        check("DONE is terminal (never transitions back to COMING/WAITING/FAILED)",
            !kp.canTransition(KeepState.DONE, KeepState.COMING)
                && !kp.canTransition(KeepState.DONE, KeepState.WAITING)
                && !kp.canTransition(KeepState.DONE, KeepState.FAILED)
                && !kp.canTransition(KeepState.DONE, KeepState.ADDRESS));

        // 2. 32 MiB pieces & strict 206 Content-Range validation
        check("PIECE_BYTES is 32 MiB", KeepPlan.PIECE_BYTES == 32L * mb);
        PieceRange p0 = kp.nextPiece(0L, 70L * mb);
        check("piece 0 of 70 MiB is 0..(32MiB-1)",
            p0 != null && p0.getStart() == 0L && p0.getEnd() == 32L * mb - 1L && p0.getLength() == 32L * mb);
        PieceRange p1 = kp.nextPiece(32L * mb, 70L * mb);
        check("piece 1 of 70 MiB is 32MiB..(64MiB-1)",
            p1 != null && p1.getStart() == 32L * mb && p1.getEnd() == 64L * mb - 1L);
        PieceRange p2 = kp.nextPiece(64L * mb, 70L * mb);
        check("final piece 2 of 70 MiB is 64MiB..(70MiB-1)",
            p2 != null && p2.getStart() == 64L * mb && p2.getEnd() == 70L * mb - 1L && p2.getLength() == 6L * mb);
        check("nextPiece at totalBytes returns null (done)", kp.nextPiece(70L * mb, 70L * mb) == null);

        PieceHeaderVerdict okV = kp.checkPieceHeader(
            206, "bytes 0-" + (32L * mb - 1L) + "/" + (70L * mb), 32L * mb, p0, 70L * mb);
        check("exact 206 with matching Content-Range & Content-Length -> Accept",
            okV instanceof PieceHeaderVerdict.Accept && ((PieceHeaderVerdict.Accept) okV).getExpectedBytes() == 32L * mb);
        check("200 OK instead of 206 -> Retry (never accepted)",
            kp.checkPieceHeader(200, "bytes 0-" + (32L * mb - 1L) + "/" + (70L * mb), 32L * mb, p0, 70L * mb)
                == PieceHeaderVerdict.Retry.INSTANCE);
        check("206 with wrong end byte -> Retry",
            kp.checkPieceHeader(206, "bytes 0-100/" + (70L * mb), 101L, p0, 70L * mb)
                == PieceHeaderVerdict.Retry.INSTANCE);
        check("206 with missing Content-Range -> Retry",
            kp.checkPieceHeader(206, null, 32L * mb, p0, 70L * mb) == PieceHeaderVerdict.Retry.INSTANCE);
        check("206 with wildcard total /* -> Retry",
            kp.checkPieceHeader(206, "bytes 0-" + (32L * mb - 1L) + "/*", 32L * mb, p0, 70L * mb)
                == PieceHeaderVerdict.Retry.INSTANCE);
        check("206 with mismatched Content-Length -> Retry",
            kp.checkPieceHeader(206, "bytes 0-" + (32L * mb - 1L) + "/" + (70L * mb), 1234L, p0, 70L * mb)
                == PieceHeaderVerdict.Retry.INSTANCE);
        check("206 with changed total size -> SizeMismatch",
            kp.checkPieceHeader(206, "bytes 0-" + (32L * mb - 1L) + "/" + (75L * mb), 32L * mb, p0, 70L * mb)
                == PieceHeaderVerdict.SizeMismatch.INSTANCE);
        PieceRange smallReq = kp.nextPiece(0L, 0L);
        PieceHeaderVerdict smallOk = kp.checkPieceHeader(206, "bytes 0-999/1000", 1000L, smallReq, 0L);
        check("unknown total size accepts smaller-than-32MiB complete 206 range",
            smallOk instanceof PieceHeaderVerdict.Accept
                && ((PieceHeaderVerdict.Accept) smallOk).getRange().getTotal() == 1000L
                && ((PieceHeaderVerdict.Accept) smallOk).getExpectedBytes() == 1000L);
        check("401/403/404/410/451 -> AddressExpired",
            kp.checkPieceHeader(403, null, null, p0, 70L * mb) == PieceHeaderVerdict.AddressExpired.INSTANCE
                && kp.checkPieceHeader(404, null, null, p0, 70L * mb) == PieceHeaderVerdict.AddressExpired.INSTANCE
                && kp.checkPieceHeader(410, null, null, p0, 70L * mb) == PieceHeaderVerdict.AddressExpired.INSTANCE);
        check("503 / 429 -> Retry",
            kp.checkPieceHeader(503, null, null, p0, 70L * mb) == PieceHeaderVerdict.Retry.INSTANCE
                && kp.checkPieceHeader(429, null, null, p0, 70L * mb) == PieceHeaderVerdict.Retry.INSTANCE);
        check("416 with different total -> SizeMismatch",
            kp.checkPieceHeader(416, "bytes */99999", null, p1, 70L * mb) == PieceHeaderVerdict.SizeMismatch.INSTANCE);
        check("piece body validation requires exact byte count AND EOF",
            kp.isPieceBodyValid(1000L, 1000L, true)
                && !kp.isPieceBodyValid(1000L, 999L, true)
                && !kp.isPieceBodyValid(1000L, 1000L, false));

        // 3. Retry schedule: 2, 5, 15, 60 s, then every 5 min (300 s)
        check("retry delays follow 2, 5, 15, 60 s, then 5 min",
            kp.retryDelayMs(1) == 2_000L
                && kp.retryDelayMs(2) == 5_000L
                && kp.retryDelayMs(3) == 15_000L
                && kp.retryDelayMs(4) == 60_000L
                && kp.retryDelayMs(5) == 300_000L
                && kp.retryDelayMs(6) == 300_000L
                && kp.retryDelayMs(20) == 300_000L);

        // 4. Room left (1 GiB minimum free)
        check("MIN_FREE_BYTES is 1 GiB", KeepPlan.MIN_FREE_BYTES == gb);
        check("exact 1 GiB left after download -> allowed", kp.hasRoomFor(gb + 500L * mb, 500L * mb, 0L));
        check("1 byte below 1 GiB left -> refused", !kp.hasRoomFor(gb + 500L * mb - 1L, 500L * mb, 0L));
        check("reserved bytes of concurrent transfer accounted for",
            !kp.hasRoomFor(gb + 800L * mb, 500L * mb, 400L * mb)
                && kp.hasRoomFor(gb + 900L * mb, 500L * mb, 400L * mb));
        check("unknown size (0) requires 1 GiB + 32 MiB free",
            kp.hasRoomFor(gb + 32L * mb, 0L, 0L) && !kp.hasRoomFor(gb + 32L * mb - 1L, 0L, 0L));

        // 5. Concurrency (2 at a time), Wi-Fi gating, retry timing, offline
        List<ScheduleCandidate> fourWaiting = Arrays.asList(
            new ScheduleCandidate("k1", KeepState.WAITING, false, 100L * mb, 0L, 0L),
            new ScheduleCandidate("k2", KeepState.WAITING, true, 100L * mb, 0L, 0L),
            new ScheduleCandidate("k3", KeepState.WAITING, false, 100L * mb, 0L, 0L),
            new ScheduleCandidate("k4", KeepState.WAITING, false, 100L * mb, 0L, 0L)
        );
        check("on Wi-Fi, 4 waiting items start strictly 2 at a time",
            Arrays.asList("k1", "k2").equals(kp.selectToStart(fourWaiting, 1000L, true, true, 10L * gb)));
        check("on mobile data (metered), only keepNow (allowMetered=true) starts",
            Collections.singletonList("k2").equals(kp.selectToStart(fourWaiting, 1000L, true, false, 10L * gb)));
        check("offline starts 0 items",
            kp.selectToStart(fourWaiting, 1000L, false, true, 10L * gb).isEmpty());
        List<ScheduleCandidate> oneComingOneBackingOff = Arrays.asList(
            new ScheduleCandidate("k1", KeepState.COMING, false, 100L * mb, 10L * mb, 0L),
            new ScheduleCandidate("k2", KeepState.WAITING, false, 100L * mb, 0L, 5000L),
            new ScheduleCandidate("k3", KeepState.WAITING, false, 100L * mb, 0L, 0L)
        );
        check("1 coming + 1 backing off + 1 ready -> selects only k3 (filling 2nd slot)",
            Collections.singletonList("k3").equals(kp.selectToStart(oneComingOneBackingOff, 2000L, true, true, 10L * gb)));
        check("2 items already coming -> selects 0",
            kp.selectToStart(Arrays.asList(
                new ScheduleCandidate("k1", KeepState.COMING, false, 100L * mb, 0L, 0L),
                new ScheduleCandidate("k2", KeepState.COMING, false, 100L * mb, 0L, 0L),
                new ScheduleCandidate("k3", KeepState.WAITING, false, 100L * mb, 0L, 0L)
            ), 2000L, true, true, 10L * gb).isEmpty());

        // 6. URL & header scoping
        check("isAllowedKeepUrl: https anywhere; http only on configured server",
            kp.isAllowedKeepUrl("https://media.example/x.mkv", "http://10.0.2.2:8080")
                && kp.isAllowedKeepUrl("http://10.0.2.2:8080/x.mkv", "http://10.0.2.2:8080")
                && !kp.isAllowedKeepUrl("http://10.0.2.2:9090/x.mkv", "http://10.0.2.2:8080")
                && !kp.isAllowedKeepUrl("http://other.local/x.mkv", "https://couch.example.net"));
        check("shouldSendHeaders: ONLY to configured server origin",
            kp.shouldSendHeaders("https://couch.example.net/api/sub/1", "https://couch.example.net")
                && !kp.shouldSendHeaders("https://cdn.other.net/sub.vtt", "https://couch.example.net")
                && !kp.shouldSendHeaders("http://couch.example.net/api/sub/1", "https://couch.example.net"));

        // 7. Event throttle (every state change immediate, progress <= 2/s)
        KeepEventThrottle throttle = new KeepEventThrottle(500L);
        check("first emit allowed", throttle.shouldEmit("k1", KeepState.WAITING, 1000L, false));
        check("state change emits immediately even 10 ms later",
            throttle.shouldEmit("k1", KeepState.COMING, 1010L, false));
        check("same-state progress suppressed at +499 ms",
            !throttle.shouldEmit("k1", KeepState.COMING, 1509L, false));
        check("same-state progress allowed at +500 ms",
            throttle.shouldEmit("k1", KeepState.COMING, 1510L, false));
        check("state change to DONE emits immediately",
            throttle.shouldEmit("k1", KeepState.DONE, 1520L, false));
    }

    private static void testKeepFileNamesAndSniffing() {
        KeepPlan kp = KeepPlan.INSTANCE;

        check("episode album name format: Title S1 E3.mkv",
            "Harbour Lights S1 E3.mkv".equals(
                kp.buildAlbumFileName("series-1411:1:3", "Harbour Lights", "S1 E3 · Low Tide", 2022, "mkv")));
        check("film album name format: Title (2021).mp4",
            "The Lantern Maker (2021).mp4".equals(
                kp.buildAlbumFileName("movie-680", "The Lantern Maker", "2021 · 2h 14m", 2021, "mp4")));
        check("film album name extracts year from line if missing from info",
            "The Lantern Maker (2021).mkv".equals(
                kp.buildAlbumFileName("movie-603", "The Lantern Maker", "2021", null, "mkv")));
        check("forbidden filesystem characters are left out",
            "Clock-Tower RainMistBay (2023).mp4".equals(
                kp.buildAlbumFileName("movie-634649", "Clock-Tower: Rain/Mist?*<Bay>|", "2023", 2023, "mp4")));
        check("FAT reserved name is made safe",
            "CON_.mkv".equals(kp.buildAlbumFileName("movie-1", "CON", "", null, "mkv")));

        // Video container detection: Content-Disposition > Content-Type > magic bytes > URL path > mkv
        byte[] ebmlMkv = new byte[] { 0x1A, 0x45, (byte) 0xDF, (byte) 0xA3, 0x01, 0x00, 0x00, 0x00 };
        byte[] ebmlWebm = new byte[] {
            0x1A, 0x45, (byte) 0xDF, (byte) 0xA3, 0x42, (byte) 0x82, (byte) 0x84, 'w', 'e', 'b', 'm'
        };
        byte[] mp4Ftyp = new byte[] { 0, 0, 0, 24, 'f', 't', 'y', 'p', 'i', 's', 'o', 'm' };
        byte[] movFtyp = new byte[] { 0, 0, 0, 20, 'f', 't', 'y', 'p', 'q', 't', ' ', ' ' };
        byte[] aviRiff = new byte[] { 'R', 'I', 'F', 'F', 0, 0, 0, 0, 'A', 'V', 'I', ' ' };
        byte[] mpegTs = new byte[400];
        mpegTs[0] = 0x47;
        mpegTs[188] = 0x47;
        mpegTs[376] = 0x47;

        check("detectVideoExtension prefers Content-Disposition",
            "mp4".equals(kp.detectVideoExtension("attachment; filename=\"film.mp4\"", "application/octet-stream", ebmlMkv, "/stream")));
        check("detectVideoExtension uses specific Content-Type",
            "webm".equals(kp.detectVideoExtension(null, "video/webm; codecs=vp9", null, "/stream")));
        check("detectVideoExtension ignores octet-stream and sniffs EBML MKV",
            "mkv".equals(kp.detectVideoExtension(null, "application/octet-stream", ebmlMkv, "/blob")));
        check("detectVideoExtension sniffs EBML WebM",
            "webm".equals(kp.detectVideoExtension(null, "application/octet-stream", ebmlWebm, "/blob")));
        check("detectVideoExtension sniffs ISO BMFF MP4",
            "mp4".equals(kp.detectVideoExtension(null, null, mp4Ftyp, "/blob")));
        check("detectVideoExtension sniffs QuickTime MOV",
            "mov".equals(kp.detectVideoExtension(null, null, movFtyp, "/blob")));
        check("detectVideoExtension sniffs RIFF AVI",
            "avi".equals(kp.detectVideoExtension(null, null, aviRiff, "/blob")));
        check("detectVideoExtension sniffs MPEG-TS",
            "ts".equals(kp.detectVideoExtension(null, null, mpegTs, "/blob")));
        check("detectVideoExtension falls back to URL path then mkv",
            "mp4".equals(kp.detectVideoExtension(null, null, null, "/files/movie.mp4?token=1"))
                && "mkv".equals(kp.detectVideoExtension(null, null, null, "/stream")));

        // Flat /kept/<name> validation
        check("valid kept names accepted; paths and traversal rejected",
            kp.isValidKeptName("movie-603-a1b2c3d4.jpg")
                && kp.isValidKeptName("series-1411_3_22-deadbeef.nl.vtt")
                && !kp.isValidKeptName("../kept.json")
                && !kp.isValidKeptName("a/b.jpg")
                && !kp.isValidKeptName("a\\b.jpg")
                && !kp.isValidKeptName("..%2Fkept.json")
                && !kp.isValidKeptName(""));
    }

    private static void testKeptHttpAndRange() throws Exception {
        KeepHttp http = KeepHttp.INSTANCE;
        String origin = "https://couch.example.net";
        Set<String> allowed = new HashSet<>(Arrays.asList("movie-603-11223344.jpg", "movie-603-11223344.nl.vtt"));
        Map<String, String> sameOriginHeaders = new HashMap<>();
        sameOriginHeaders.put("Referer", "https://couch.example.net/?view=phone&chrome=0");
        sameOriginHeaders.put("Sec-Fetch-Site", "same-origin");

        // Authorization
        KeptRequestAuth okAuth = http.authorizeKeptRequest(
            "https://couch.example.net/kept/movie-603-11223344.jpg", "GET", sameOriginHeaders, origin, allowed);
        check("/kept/<name> allowed for same-origin page and registered name",
            okAuth instanceof KeptRequestAuth.Allowed && "movie-603-11223344.jpg".equals(((KeptRequestAuth.Allowed) okAuth).getName()));

        KeptRequestAuth missingAuth = http.authorizeKeptRequest(
            "https://couch.example.net/kept/not-in-list.jpg", "GET", sameOriginHeaders, origin, allowed);
        check("/kept/<name> not in kept list -> 404",
            missingAuth instanceof KeptRequestAuth.Denied && ((KeptRequestAuth.Denied) missingAuth).getStatusCode() == 404);

        KeptRequestAuth pathAuth = http.authorizeKeptRequest(
            "https://couch.example.net/kept/sub/movie-603-11223344.jpg", "GET", sameOriginHeaders, origin, allowed);
        check("/kept/sub/name path rejected with 403",
            pathAuth instanceof KeptRequestAuth.Denied && ((KeptRequestAuth.Denied) pathAuth).getStatusCode() == 403);

        KeptRequestAuth travAuth = http.authorizeKeptRequest(
            "https://couch.example.net/kept/..%2Fkept.json", "GET", sameOriginHeaders, origin, allowed);
        check("/kept/..%2F traversal rejected with 403",
            travAuth instanceof KeptRequestAuth.Denied && ((KeptRequestAuth.Denied) travAuth).getStatusCode() == 403);

        KeptRequestAuth foreignUrl = http.authorizeKeptRequest(
            "https://evil.example.net/kept/movie-603-11223344.jpg", "GET", sameOriginHeaders, origin, allowed);
        check("foreign URL origin rejected with 403",
            foreignUrl instanceof KeptRequestAuth.Denied && ((KeptRequestAuth.Denied) foreignUrl).getStatusCode() == 403);

        Map<String, String> crossSiteHeaders = new HashMap<>();
        crossSiteHeaders.put("Sec-Fetch-Site", "cross-site");
        KeptRequestAuth crossSite = http.authorizeKeptRequest(
            "https://couch.example.net/kept/movie-603-11223344.jpg", "GET", crossSiteHeaders, origin, allowed);
        check("Sec-Fetch-Site: cross-site rejected with 403",
            crossSite instanceof KeptRequestAuth.Denied && ((KeptRequestAuth.Denied) crossSite).getStatusCode() == 403);

        Map<String, String> badReferer = new HashMap<>();
        badReferer.put("Referer", "https://evil.example.net/page");
        KeptRequestAuth refDenied = http.authorizeKeptRequest(
            "https://couch.example.net/kept/movie-603-11223344.jpg", "GET", badReferer, origin, allowed);
        check("foreign Referer rejected with 403",
            refDenied instanceof KeptRequestAuth.Denied && ((KeptRequestAuth.Denied) refDenied).getStatusCode() == 403);

        KeptRequestAuth postDenied = http.authorizeKeptRequest(
            "https://couch.example.net/kept/movie-603-11223344.jpg", "POST", sameOriginHeaders, origin, allowed);
        check("POST to /kept/<name> rejected with 405",
            postDenied instanceof KeptRequestAuth.Denied && ((KeptRequestAuth.Denied) postDenied).getStatusCode() == 405);

        // Response length, type, and Range handling
        HttpFilePlan fullVtt = http.planFileResponse("movie-603-11223344.nl.vtt", 100L, null, false, "no-store");
        check("full .vtt response: 200, text/vtt, utf-8, Content-Length 100, Accept-Ranges bytes",
            fullVtt.getStatusCode() == 200
                && "text/vtt".equals(fullVtt.getMimeType())
                && "utf-8".equals(fullVtt.getEncoding())
                && "100".equals(fullVtt.getHeaders().get("Content-Length"))
                && "bytes".equals(fullVtt.getHeaders().get("Accept-Ranges"))
                && fullVtt.getSendBody());

        HttpFilePlan headJpg = http.planFileResponse("movie-603-11223344.jpg", 2048L, null, true, "no-store");
        check("HEAD .jpg response: 200, image/jpeg, Content-Length 2048, sendBody=false",
            headJpg.getStatusCode() == 200
                && "image/jpeg".equals(headJpg.getMimeType())
                && headJpg.getEncoding() == null
                && "2048".equals(headJpg.getHeaders().get("Content-Length"))
                && !headJpg.getSendBody());

        HttpFilePlan rClosed = http.planFileResponse("a.jpg", 100L, "bytes=10-19", false, "no-store");
        check("Range bytes=10-19 -> 206, bytes 10-19/100, length 10, offset 10",
            rClosed.getStatusCode() == 206
                && "bytes 10-19/100".equals(rClosed.getHeaders().get("Content-Range"))
                && "10".equals(rClosed.getHeaders().get("Content-Length"))
                && rClosed.getStartOffset() == 10L
                && rClosed.getContentLength() == 10L);

        HttpFilePlan rClamped = http.planFileResponse("a.jpg", 100L, "bytes=90-500", false, "no-store");
        check("Range bytes=90-500 clamped to end -> 206, bytes 90-99/100, length 10",
            rClamped.getStatusCode() == 206
                && "bytes 90-99/100".equals(rClamped.getHeaders().get("Content-Range"))
                && rClamped.getContentLength() == 10L);

        HttpFilePlan rOpen = http.planFileResponse("a.jpg", 100L, "bytes=80-", false, "no-store");
        check("Range bytes=80- -> 206, bytes 80-99/100, length 20",
            rOpen.getStatusCode() == 206
                && "bytes 80-99/100".equals(rOpen.getHeaders().get("Content-Range"))
                && rOpen.getContentLength() == 20L);

        HttpFilePlan rSuffix = http.planFileResponse("a.jpg", 100L, "bytes=-15", false, "no-store");
        check("Range bytes=-15 -> 206, bytes 85-99/100, length 15",
            rSuffix.getStatusCode() == 206
                && "bytes 85-99/100".equals(rSuffix.getHeaders().get("Content-Range"))
                && rSuffix.getStartOffset() == 85L
                && rSuffix.getContentLength() == 15L);

        HttpFilePlan rBad1 = http.planFileResponse("a.jpg", 100L, "bytes=100-110", false, "no-store");
        HttpFilePlan rBad2 = http.planFileResponse("a.jpg", 100L, "bytes=50-20", false, "no-store");
        HttpFilePlan rBad3 = http.planFileResponse("a.jpg", 100L, "bytes=-0", false, "no-store");
        check("unsatisfiable ranges -> 416 with Content-Range bytes */100",
            rBad1.getStatusCode() == 416 && "bytes */100".equals(rBad1.getHeaders().get("Content-Range")) && !rBad1.getSendBody()
                && rBad2.getStatusCode() == 416
                && rBad3.getStatusCode() == 416);

        // BoundedInputStream limits output strictly to requested slice length
        BoundedInputStream bis = new BoundedInputStream(new ByteArrayInputStream("0123456789".getBytes(StandardCharsets.UTF_8)), 4L);
        byte[] slice = bis.readAllBytes();
        bis.close();
        check("BoundedInputStream stops at exact slice length", "0123".equals(new String(slice, StandardCharsets.UTF_8)));
    }

    private static void testOfflinePageManifestRoutingAndSync() throws Exception {
        OfflinePagePlan op = OfflinePagePlan.INSTANCE;
        byte[] htmlV1 = "<html>v1</html>".getBytes(StandardCharsets.UTF_8);
        byte[] jsShared = "console.log('shared');".getBytes(StandardCharsets.UTF_8);
        byte[] htmlV2 = "<html>v2-new</html>".getBytes(StandardCharsets.UTF_8);
        String shaHtmlV1 = KeepPlan.INSTANCE.sha256Hex(htmlV1);
        String shaJsShared = KeepPlan.INSTANCE.sha256Hex(jsShared);
        String shaHtmlV2 = KeepPlan.INSTANCE.sha256Hex(htmlV2);

        String m1Json = "{\"release\":1,\"files\":["
            + "{\"path\":\"index.html\",\"bytes\":" + htmlV1.length + ",\"sha256\":\"" + shaHtmlV1 + "\"},"
            + "{\"path\":\"js/main.js\",\"bytes\":" + jsShared.length + ",\"sha256\":\"" + shaJsShared + "\"}"
            + "]}";
        OfflinePageManifest m1 = op.parseManifest(m1Json);
        check("parseManifest accepts valid release 1 files.json",
            m1 != null && "1".equals(m1.getRelease()) && m1.getFiles().size() == 2);

        // The list as scripts/stamp.mjs of the page writes it: every path begins with "/", and the page itself is "/".
        OfflinePageManifest asWritten = op.parseManifest("{\"release\":8,\"build\":\"0123456789ab\",\"files\":["
            + "{\"path\":\"/\",\"bytes\":" + htmlV1.length + ",\"sha256\":\"" + shaHtmlV1 + "\"},"
            + "{\"path\":\"/js/main.js\",\"bytes\":" + jsShared.length + ",\"sha256\":\"" + shaJsShared + "\"}"
            + "]}");
        check("parseManifest reads the list of the page with the page itself as /",
            asWritten != null && "8".equals(asWritten.getRelease()) && asWritten.getFiles().size() == 2
                && "index.html".equals(asWritten.getFiles().get(0).getPath())
                && "js/main.js".equals(asWritten.getFiles().get(1).getPath()));
        check("parseManifest refuses the page twice, once as / and once as index.html",
            op.parseManifest("{\"release\":1,\"files\":[{\"path\":\"/\",\"bytes\":5,\"sha256\":\"" + shaHtmlV1 + "\"},{\"path\":\"index.html\",\"bytes\":5,\"sha256\":\"" + shaHtmlV1 + "\"}]}") == null);
        check("the page itself is fetched at the address everybody opens",
            "https://couch.example.net/".equals(op.fileUrl("https://couch.example.net/", "", "index.html"))
                && "https://couch.example.net/t56/".equals(op.fileUrl("https://couch.example.net", "/t56/", "index.html"))
                && "https://couch.example.net/js/main.js".equals(op.fileUrl("https://couch.example.net", "", "js/main.js")));

        check("parseManifest rejects missing index.html",
            op.parseManifest("{\"release\":1,\"files\":[{\"path\":\"js/main.js\",\"bytes\":5,\"sha256\":\"" + shaJsShared + "\"}]}") == null);
        check("parseManifest rejects traversal path",
            op.parseManifest("{\"release\":1,\"files\":[{\"path\":\"index.html\",\"bytes\":5,\"sha256\":\"" + shaHtmlV1 + "\"},{\"path\":\"../secret\",\"bytes\":5,\"sha256\":\"" + shaJsShared + "\"}]}") == null);
        check("parseManifest rejects /api/ or /kept/ shadow paths",
            op.parseManifest("{\"release\":1,\"files\":[{\"path\":\"index.html\",\"bytes\":5,\"sha256\":\"" + shaHtmlV1 + "\"},{\"path\":\"api/health\",\"bytes\":5,\"sha256\":\"" + shaJsShared + "\"}]}") == null
                && op.parseManifest("{\"release\":1,\"files\":[{\"path\":\"index.html\",\"bytes\":5,\"sha256\":\"" + shaHtmlV1 + "\"},{\"path\":\"kept/x.jpg\",\"bytes\":5,\"sha256\":\"" + shaJsShared + "\"}]}") == null);

        // Request routing
        Set<String> paths = new HashSet<>(Arrays.asList("index.html", "js/main.js", "css/phone.css"));
        String origin = "https://couch.example.net";
        check("root URL with query maps to index.html",
            new OfflinePageRoute.PageFile("index.html").equals(
                op.classifyRequest("https://couch.example.net/?view=phone&chrome=0", origin, "", paths)));
        check("manifest asset with query string maps to js/main.js",
            new OfflinePageRoute.PageFile("js/main.js").equals(
                op.classifyRequest("https://couch.example.net/js/main.js?v=17", origin, "", paths)));
        check("/api/... routes to Api (stays unanswered offline)",
            op.classifyRequest("https://couch.example.net/api/health", origin, "", paths) == OfflinePageRoute.Api.INSTANCE
                && op.classifyRequest("https://couch.example.net/api/play/movie-603", origin, "", paths) == OfflinePageRoute.Api.INSTANCE);
        check("/kept/... routes to Kept",
            op.classifyRequest("https://couch.example.net/kept/a.jpg", origin, "", paths) == OfflinePageRoute.Kept.INSTANCE);
        check("unlisted file and foreign origin route to Network",
            op.classifyRequest("https://couch.example.net/app/android.json", origin, "", paths) == OfflinePageRoute.Network.INSTANCE
                && op.classifyRequest("https://other.example.net/js/main.js", origin, "", paths) == OfflinePageRoute.Network.INSTANCE);
        check("/t56 base path routes /t56/ and /t56/js/main.js cleanly",
            new OfflinePageRoute.PageFile("index.html").equals(
                op.classifyRequest("https://couch.example.net/t56/?view=phone&chrome=0", origin, "/t56", paths))
                && new OfflinePageRoute.PageFile("js/main.js").equals(
                    op.classifyRequest("https://couch.example.net/t56/js/main.js", origin, "/t56", paths)));

        // Atomic staging, unchanged-file reuse, and rollback on corrupt release
        File tmpDir = Files.createTempDirectory("couch-offline-test").toFile();
        try {
            OfflinePageFiles store = new OfflinePageFiles(tmpDir);
            check("no active offline copy initially", store.loadActive() == null);

            List<String> fetchedV1 = new ArrayList<>();
            boolean ok1 = store.syncManifest(origin, "", m1, (relPath, dest, expected) -> {
                fetchedV1.add(relPath);
                try {
                    Files.write(dest.toPath(), "index.html".equals(relPath) ? htmlV1 : jsShared);
                    return true;
                } catch (Exception e) {
                    return false;
                }
            });
            ActiveOfflinePage active1 = store.loadActive();
            check("release 1 downloads all files, verifies them, and activates",
                ok1 && fetchedV1.size() == 2 && active1 != null && "1".equals(active1.getRelease())
                    && store.resolveFile(active1, "index.html") != null
                    && store.resolveFile(active1, "js/main.js") != null);

            // Release 2: index.html changed, js/main.js UNCHANGED -> must reuse js/main.js without fetching it!
            String m2Json = "{\"release\":2,\"files\":["
                + "{\"path\":\"index.html\",\"bytes\":" + htmlV2.length + ",\"sha256\":\"" + shaHtmlV2 + "\"},"
                + "{\"path\":\"js/main.js\",\"bytes\":" + jsShared.length + ",\"sha256\":\"" + shaJsShared + "\"}"
                + "]}";
            OfflinePageManifest m2 = op.parseManifest(m2Json);
            List<String> fetchedV2 = new ArrayList<>();
            boolean ok2 = store.syncManifest(origin, "", m2, (relPath, dest, expected) -> {
                fetchedV2.add(relPath);
                try {
                    Files.write(dest.toPath(), htmlV2);
                    return true;
                } catch (Exception e) {
                    return false;
                }
            });
            ActiveOfflinePage active2 = store.loadActive();
            check("release 2 reuses unchanged js/main.js and fetches only new index.html",
                ok2 && Collections.singletonList("index.html").equals(fetchedV2)
                    && active2 != null && "2".equals(active2.getRelease()));
            File index2 = store.resolveFile(active2, "index.html");
            check("release 2 serves new index.html content",
                index2 != null && "<html>v2-new</html>".equals(Files.readString(index2.toPath(), StandardCharsets.UTF_8)));

            // Release 3: one file delivers bad bytes (SHA-256 mismatch) -> MUST NOT replace active release 2!
            String m3Json = "{\"release\":3,\"files\":["
                + "{\"path\":\"index.html\",\"bytes\":" + htmlV1.length + ",\"sha256\":\"" + shaHtmlV1 + "\"},"
                + "{\"path\":\"js/main.js\",\"bytes\":" + jsShared.length + ",\"sha256\":\"" + shaJsShared + "\"}"
                + "]}";
            OfflinePageManifest m3 = op.parseManifest(m3Json);
            boolean ok3 = store.syncManifest(origin, "", m3, (relPath, dest, expected) -> {
                try {
                    // Wrong bytes with same length -> fails SHA-256 check!
                    Files.write(dest.toPath(), "<html>BAD!</html>".substring(0, htmlV1.length).getBytes(StandardCharsets.UTF_8));
                    return true;
                } catch (Exception e) {
                    return false;
                }
            });
            ActiveOfflinePage afterBad = store.loadActive();
            check("corrupted release 3 is rejected and release 2 remains active untouched",
                !ok3 && afterBad != null && "2".equals(afterBad.getRelease()) && store.isActiveIntact(afterBad));
        } finally {
            deleteTree(tmpDir);
        }
    }

    private static byte[] readClassBytes(Class<?> cls) throws Exception {
        try (InputStream in = cls.getResourceAsStream(cls.getSimpleName() + ".class")) {
            if (in == null) throw new AssertionError("Missing class resource for " + cls.getName());
            return in.readAllBytes();
        }
    }

    private static boolean containsAscii(byte[] data, String needle) {
        byte[] pat = needle.getBytes(StandardCharsets.US_ASCII);
        outer:
        for (int i = 0; i <= data.length - pat.length; i++) {
            for (int j = 0; j < pat.length; j++) {
                if (data[i + j] != pat[j]) continue outer;
            }
            return true;
        }
        return false;
    }

    private static void testFinding1UdtJobStanding() {
        KeepPlan kp = KeepPlan.INSTANCE;
        PendingTransferJob pendingUdtWifi = new PendingTransferJob(true, true, true);
        PendingTransferJob pendingBgWifi = new PendingTransferJob(true, true, false);
        PendingTransferJob pendingUdtAny = new PendingTransferJob(true, false, true);

        check("F1: background network flicker NEVER replaces pending UDT job with same requireUnmetered",
            kp.planTransferJob(true, true, false, null, pendingUdtWifi, false) == TransferJobAction.KeepAsIs.INSTANCE);
        check("F1: background flicker NEVER replaces pending any-network UDT job with same need",
            kp.planTransferJob(true, false, false, null, pendingUdtAny, false) == TransferJobAction.KeepAsIs.INSTANCE);
        check("F1: background reschedules only when pending job constraint actually differs",
            new TransferJobAction.Schedule(true, false).equals(
                kp.planTransferJob(true, true, false, null, pendingUdtAny, false)));
        check("F1: foreground open upgrades a pending non-UDT job back to UDT",
            new TransferJobAction.Schedule(true, true).equals(
                kp.planTransferJob(true, true, false, null, pendingBgWifi, true)));
        check("F1: running unmetered job broadens when keepNow removes unmetered requirement",
            new TransferJobAction.Schedule(false, true).equals(
                kp.planTransferJob(true, false, true, Boolean.TRUE, PendingTransferJob.Companion.getNONE(), true)));
        check("F1: running job is untouched when requirement did not broaden",
            kp.planTransferJob(true, true, true, Boolean.TRUE, PendingTransferJob.Companion.getNONE(), false)
                == TransferJobAction.KeepAsIs.INSTANCE);
        check("F1: no queued items cancels pending job only when no host is running",
            kp.planTransferJob(false, true, false, null, pendingUdtWifi, false) == TransferJobAction.Cancel.INSTANCE
                && kp.planTransferJob(false, true, true, Boolean.TRUE, PendingTransferJob.Companion.getNONE(), false)
                    == TransferJobAction.KeepAsIs.INSTANCE);

        check("F1: fallback to non-UDT is refused when pending UDT job has same need",
            !kp.shouldFallbackToNonUdtSchedule(true, pendingUdtWifi)
                && kp.shouldFallbackToNonUdtSchedule(false, pendingUdtWifi)
                && kp.shouldFallbackToNonUdtSchedule(true, PendingTransferJob.Companion.getNONE()));

        check("F1: loop exit on offline/metered break reschedules SAME UDT job via finishHost(true)",
            new LoopExitJobAction.FinishHost(true).equals(
                kp.planLoopExitJob(true, true, Boolean.TRUE, false, false))
                && new LoopExitJobAction.FinishHost(true).equals(
                    kp.planLoopExitJob(true, false, Boolean.FALSE, false, false)));
        check("F1: loop exit finishes and schedules new constraint only when constraint changed",
            new LoopExitJobAction.FinishAndSchedule(true, false).equals(
                kp.planLoopExitJob(true, true, Boolean.FALSE, false, false)));
        check("F1: loop exit never overwrites or reschedules when a newer host/schedule took over",
            new LoopExitJobAction.FinishHost(false).equals(
                kp.planLoopExitJob(true, true, Boolean.TRUE, true, false))
                && new LoopExitJobAction.FinishHost(false).equals(
                    kp.planLoopExitJob(true, true, Boolean.FALSE, true, false)));
        check("F1: loop exit with nothing remaining finishes without rescheduling",
            new LoopExitJobAction.FinishHost(false).equals(
                kp.planLoopExitJob(false, true, Boolean.TRUE, false, false)));
    }

    private static void testFinding2WorkerOwnershipAndReplace() {
        KeepPlan kp = KeepPlan.INSTANCE;
        check("F2: active unstopped worker matching file may write and report liveGot",
            kp.canWorkerWriteRecord(true, false, "file-A", "file-A")
                && kp.canReportWorkerLiveGot(true, false, "file-A", "file-A"));
        check("F2: stopped worker (marked REPLACED inside lock) may NOT write or report liveGot",
            !kp.canWorkerWriteRecord(true, true, "file-A", "file-A")
                && !kp.canReportWorkerLiveGot(true, true, "file-A", "file-A"));
        check("F2: worker with old file id may NOT write onto new file record",
            !kp.canWorkerWriteRecord(true, false, "file-A", "file-B")
                && !kp.canReportWorkerLiveGot(true, false, "file-A", "file-B"));
        check("F2: superseded worker (not current for key) may NOT write even with same file id",
            !kp.canWorkerWriteRecord(false, false, "file-A", "file-A")
                && !kp.canWorkerWriteRecord(true, false, "file-A", null));
        check("F2: terminal stop reasons (REPLACED/USER_STOPPED) are never downgraded by transient stops",
            kp.mergeStopReason(KeepStopReason.REPLACED, KeepStopReason.OFFLINE) == KeepStopReason.REPLACED
                && kp.mergeStopReason(KeepStopReason.USER_STOPPED, KeepStopReason.METERED) == KeepStopReason.USER_STOPPED
                && kp.mergeStopReason(KeepStopReason.OFFLINE, KeepStopReason.REPLACED) == KeepStopReason.REPLACED
                && kp.mergeStopReason(KeepStopReason.HOST_STOPPED, KeepStopReason.USER_STOPPED) == KeepStopReason.USER_STOPPED);
    }

    private static void testFinding3QuietUpdateWaitsForActiveDownloads() {
        KeepPlan kp = KeepPlan.INSTANCE;
        UpdatePolicy up = UpdatePolicy.INSTANCE;
        long t0 = 1_700_000_000_000L;
        long min = 60_000L;

        ScheduleCandidate coming = new ScheduleCandidate("k1", KeepState.COMING, false, 100L, 10L, 0L);
        ScheduleCandidate waitingWifi = new ScheduleCandidate("k2", KeepState.WAITING, false, 100L, 0L, 0L);
        ScheduleCandidate waitingMetered = new ScheduleCandidate("k3", KeepState.WAITING, true, 100L, 0L, 0L);
        ScheduleCandidate wifiOnly = new ScheduleCandidate("k4", KeepState.WIFI, false, 100L, 0L, 0L);
        ScheduleCandidate done = new ScheduleCandidate("k5", KeepState.DONE, false, 100L, 100L, 0L);
        ScheduleCandidate failed = new ScheduleCandidate("k6", KeepState.FAILED, false, 100L, 0L, 0L);

        check("F3: COMING or active worker holds back quiet update",
            kp.hasTransferBlockingQuietUpdate(Collections.singletonList(coming), false, true, true)
                && kp.hasTransferBlockingQuietUpdate(Collections.emptyList(), true, false, false));
        check("F3: WAITING item runnable on Wi-Fi holds back quiet update",
            kp.hasTransferBlockingQuietUpdate(Collections.singletonList(waitingWifi), false, true, true));
        check("F3: WAITING item with allowMetered on mobile data holds back quiet update",
            kp.hasTransferBlockingQuietUpdate(Collections.singletonList(waitingMetered), false, true, false));
        check("F3: WIFI-only item on mobile data does NOT hold back quiet update",
            !kp.hasTransferBlockingQuietUpdate(Collections.singletonList(wifiOnly), false, true, false)
                && !kp.hasTransferBlockingQuietUpdate(Collections.singletonList(waitingWifi), false, true, false));
        check("F3: WAITING/WIFI items offline do NOT hold back quiet update",
            !kp.hasTransferBlockingQuietUpdate(Arrays.asList(waitingWifi, waitingMetered, wifiOnly), false, false, false));
        check("F3: WIFI item when Wi-Fi is connected (before reconcile) DOES hold back quiet update",
            kp.hasTransferBlockingQuietUpdate(Collections.singletonList(wifiOnly), false, true, true));
        check("F3: DONE/FAILED items do NOT hold back quiet update",
            !kp.hasTransferBlockingQuietUpdate(Arrays.asList(done, failed), false, true, true));

        check("F3: phone quiet install at 60m bg defers (SCHEDULE_QUIET) while blocking transfer runs",
            up.decideInstallAction(
                false, 34, false, false, false, false, 60L * min,
                true, 6L, 5L, -1L, 0L, 0L, false, t0, true) == InstallAction.SCHEDULE_QUIET);
        check("F3: defer delay while transfer blocks is at least QUIET_TRANSFER_DEFER_MS (5 min)",
            up.phoneQuietInstallDelayMs(60L * min, true) == UpdatePolicy.QUIET_TRANSFER_DEFER_MS
                && up.phoneQuietInstallDelayMs(60L * min, false) == 0L);
        check("F3: phone quiet install commits at 60m bg when nothing blocks",
            up.decideInstallAction(
                false, 34, false, false, false, false, 60L * min,
                true, 6L, 5L, -1L, 0L, 0L, false, t0, false) == InstallAction.COMMIT_QUIET);
        check("F3: manual/user-prompted install in foreground is NOT blocked by transfers",
            up.decideInstallAction(
                false, 34, true, false, false, false, 0L,
                true, 6L, 5L, 6L, 0L, 0L, false, t0, true) == InstallAction.COMMIT_USER_PROMPT);
        check("F3: TV quiet install is unaffected by transfer flag",
            up.decideInstallAction(
                true, 34, false, false, false, false, 0L,
                true, 6L, 5L, -1L, 0L, 0L, false, t0, true) == InstallAction.COMMIT_QUIET);
    }

    private static void testFinding5StorageTriStateAndFinalizeCheck() {
        KeepPlan kp = KeepPlan.INSTANCE;
        check("F5: unmounted storage -> UNAVAILABLE (never pruned)",
            kp.classifyMediaStorePresence(false, true, true, true, false, false, true, 100L, false, false) == VideoPresence.UNAVAILABLE
                && !kp.shouldPruneVideo(VideoPresence.UNAVAILABLE));
        check("F5: null cursor -> UNAVAILABLE (never pruned)",
            kp.classifyMediaStorePresence(true, false, false, true, false, false, false, -1L, false, false) == VideoPresence.UNAVAILABLE);
        check("F5: null PFD -> UNAVAILABLE (never pruned)",
            kp.classifyMediaStorePresence(true, true, true, true, false, false, false, -1L, false, false) == VideoPresence.UNAVAILABLE);
        check("F5: transient MediaProvider error -> UNAVAILABLE (never pruned)",
            kp.classifyMediaStorePresence(true, true, true, true, false, false, false, -1L, false, true) == VideoPresence.UNAVAILABLE);
        check("F5: FileNotFoundException -> MISSING (pruned)",
            kp.classifyMediaStorePresence(true, true, true, true, false, false, false, -1L, true, false) == VideoPresence.MISSING
                && kp.shouldPruneVideo(VideoPresence.MISSING));
        check("F5: confirmed empty cursor -> MISSING",
            kp.classifyMediaStorePresence(true, true, false, true, false, false, false, -1L, false, false) == VideoPresence.MISSING);
        check("F5: IS_PENDING != 0 on done record -> MISSING",
            kp.classifyMediaStorePresence(true, true, true, true, true, false, true, 100L, false, false) == VideoPresence.MISSING);
        check("F5: IS_TRASHED != 0 -> MISSING",
            kp.classifyMediaStorePresence(true, true, true, true, false, true, true, 100L, false, false) == VideoPresence.MISSING);
        check("F5: confirmed 0-byte done file -> MISSING",
            kp.classifyMediaStorePresence(true, true, true, true, false, false, true, 0L, false, false) == VideoPresence.MISSING);
        check("F5: readable non-empty row -> PRESENT (not pruned)",
            kp.classifyMediaStorePresence(true, true, true, true, false, false, true, 4096L, false, false) == VideoPresence.PRESENT
                && !kp.shouldPruneVideo(VideoPresence.PRESENT));
        check("F5: finalizeVideo rejects null/unknown/mismatched statSize and accepts exact length",
            !kp.isFinalizedLengthValid(null, 1000L)
                && !kp.isFinalizedLengthValid(-1L, 1000L)
                && !kp.isFinalizedLengthValid(999L, 1000L)
                && kp.isFinalizedLengthValid(1000L, 1000L));
    }

    private static void testFinding6StopAtEveryMomentRule() {
        KeepPlan kp = KeepPlan.INSTANCE;
        boolean[] bools = new boolean[] { false, true };
        int checked = 0;
        for (WorkerPhase phase : WorkerPhase.values()) {
            for (KeepStopReason reason : KeepStopReason.values()) {
                for (boolean online : bools) {
                    for (boolean unmetered : bools) {
                        for (boolean allowMetered : bools) {
                            WorkerStopOutcome out = kp.resolveWorkerStop(phase, reason, online, unmetered, allowMetered);
                            if (reason == KeepStopReason.USER_STOPPED || reason == KeepStopReason.REPLACED) {
                                if (out != WorkerStopOutcome.CleanupOwnFiles.INSTANCE) {
                                    throw new AssertionError("Expected CleanupOwnFiles for " + phase + "/" + reason);
                                }
                            } else {
                                if (!(out instanceof WorkerStopOutcome.TransitionTo)) {
                                    throw new AssertionError("Expected TransitionTo for " + phase + "/" + reason);
                                }
                                KeepState target = ((WorkerStopOutcome.TransitionTo) out).getState();
                                if (target == KeepState.COMING || !kp.canTransition(KeepState.COMING, target)) {
                                    throw new AssertionError("Invalid target " + target + " for " + phase + "/" + reason);
                                }
                                if (phase == WorkerPhase.FINALIZED) {
                                    if (target != KeepState.DONE) {
                                        throw new AssertionError("Expected DONE after FINALIZED for " + reason + ", got " + target);
                                    }
                                } else {
                                    KeepState expected;
                                    if (reason == KeepStopReason.METERED) {
                                        expected = allowMetered ? KeepState.WAITING : KeepState.WIFI;
                                    } else {
                                        expected = (online && !unmetered && !allowMetered) ? KeepState.WIFI : KeepState.WAITING;
                                    }
                                    if (target != expected) {
                                        throw new AssertionError("Expected " + expected + " for " + phase + "/" + reason + ", got " + target);
                                    }
                                }
                            }
                            checked++;
                        }
                    }
                }
            }
        }
        check("F6: all " + checked + " stop-at-any-moment combinations never leave COMING and finalize cleanly",
            checked == 4 * 6 * 2 * 2 * 2);
    }

    private static void testFinding7GalleryDeleteRemovedEvent() {
        KeptRecord present = new KeptRecord(
            "movie-1", "f1", KeepState.DONE, "https://secret.invalid/1.mkv",
            100L, 100L, 1L, false, "Keep", "2020", 0L, null, Collections.emptyMap(),
            "content://media/1", "Keep.mkv", "video/x-matroska", null, null, Collections.emptyList(),
            true, "movie-1-aaaa.jpg", null, Collections.emptyList()
        );
        KeptRecord missing = new KeptRecord(
            "movie-gone", "f2", KeepState.DONE, "https://secret.invalid/2.mkv",
            100L, 100L, 2L, false, "Gone", "2020", 0L, null, Collections.emptyMap(),
            "content://media/2", "Gone.mkv", "video/x-matroska", null, null, Collections.emptyList(),
            true, "movie-gone-bbbb.jpg", null, Collections.singletonList(new KeptLocalWord("nl", "NL", "movie-gone-bbbb.nl.vtt"))
        );
        KeptRecord unavailable = new KeptRecord(
            "movie-busy", "f3", KeepState.DONE, "https://secret.invalid/3.mkv",
            100L, 100L, 3L, false, "Busy", "2020", 0L, null, Collections.emptyMap(),
            "content://media/3", "Busy.mkv", "video/x-matroska", null, null, Collections.emptyList(),
            true, "movie-busy-cccc.jpg", null, Collections.emptyList()
        );
        KeptRecord coming = new KeptRecord(
            "movie-coming", "f4", KeepState.COMING, "https://secret.invalid/4.mkv",
            100L, 50L, 4L, false, "Coming", "2020", 0L, null, Collections.emptyMap(),
            "content://media/4", "Coming.mkv", "video/x-matroska", null, null, Collections.emptyList(),
            true, null, null, Collections.emptyList()
        );

        PrunePlan plan = KeptStore.INSTANCE.planMissingPrune(
            Arrays.asList(present, missing, unavailable, coming),
            rec -> {
                if ("movie-gone".equals(rec.getKey())) return VideoPresence.MISSING;
                if ("movie-busy".equals(rec.getKey())) return VideoPresence.UNAVAILABLE;
                return VideoPresence.PRESENT;
            }
        );
        check("F7: only confirmed MISSING done record is pruned",
            Collections.singletonList("movie-gone").equals(plan.getRemovedKeys()));
        check("F7: removed event carries exact key and state=removed with no URL leak",
            plan.getRemovedEvents().size() == 1
                && "{\"key\":\"movie-gone\",\"state\":\"removed\"}".equals(plan.getRemovedEvents().get(0))
                && !plan.getRemovedEvents().get(0).contains("secret.invalid"));
        check("F7: pruned record assets collected for cleanup",
            plan.getCandidateAssets().contains("movie-gone-bbbb.jpg")
                && plan.getCandidateAssets().contains("movie-gone-bbbb.nl.vtt"));
    }

    private static void testFinding8OfflinePagePinnedReleaseAndOpenFirst() throws Exception {
        OfflinePagePlan op = OfflinePagePlan.INSTANCE;
        byte[] htmlV1 = "<html>v1</html>".getBytes(StandardCharsets.UTF_8);
        byte[] jsV1 = "console.log('v1');".getBytes(StandardCharsets.UTF_8);
        byte[] htmlV2 = "<html>v2</html>".getBytes(StandardCharsets.UTF_8);
        byte[] jsV2 = "console.log('v2');".getBytes(StandardCharsets.UTF_8);
        String origin = "https://couch.example.net";

        OfflinePageManifest m1 = op.parseManifest("{\"release\":1,\"files\":["
            + "{\"path\":\"index.html\",\"bytes\":" + htmlV1.length + ",\"sha256\":\"" + KeepPlan.INSTANCE.sha256Hex(htmlV1) + "\"},"
            + "{\"path\":\"js/v1.js\",\"bytes\":" + jsV1.length + ",\"sha256\":\"" + KeepPlan.INSTANCE.sha256Hex(jsV1) + "\"}"
            + "]}");
        OfflinePageManifest m2 = op.parseManifest("{\"release\":2,\"files\":["
            + "{\"path\":\"index.html\",\"bytes\":" + htmlV2.length + ",\"sha256\":\"" + KeepPlan.INSTANCE.sha256Hex(htmlV2) + "\"},"
            + "{\"path\":\"js/v2.js\",\"bytes\":" + jsV2.length + ",\"sha256\":\"" + KeepPlan.INSTANCE.sha256Hex(jsV2) + "\"}"
            + "]}");

        File tmpDir = Files.createTempDirectory("couch-f8-test").toFile();
        try {
            OfflinePageFiles store = new OfflinePageFiles(tmpDir);
            boolean ok1 = store.syncManifest(origin, "", m1, (rel, dest, exp) -> {
                try {
                    Files.write(dest.toPath(), "index.html".equals(rel) ? htmlV1 : jsV1);
                    return true;
                } catch (Exception e) { return false; }
            });
            ActiveOfflinePage active1 = store.loadActive();
            check("F8: V1 activated cleanly", ok1 && active1 != null && "1".equals(active1.getRelease()));

            // Pin V1 as the current offline visit while V2 finishes syncing.
            final String pinnedV1Dir = active1.getDirName();
            boolean ok2 = store.syncManifest(
                origin, "", m2,
                () -> pinnedV1Dir,
                newActive -> pinnedV1Dir,
                (rel, dest, exp) -> {
                    try {
                        Files.write(dest.toPath(), "index.html".equals(rel) ? htmlV2 : jsV2);
                        return true;
                    } catch (Exception e) { return false; }
                }
            );
            ActiveOfflinePage active2 = store.loadActive();
            File v1Subresource = store.resolveFile(active1, "js/v1.js");
            check("F8: syncing V2 while V1 is pinned activates V2 but keeps V1 files readable on disk",
                ok2 && active2 != null && "2".equals(active2.getRelease())
                    && v1Subresource != null && "console.log('v1');".equals(Files.readString(v1Subresource.toPath(), StandardCharsets.UTF_8)));

            // Next sync after visit ends (unpinned) cleans up superseded V1 directory.
            boolean okCleanup = store.syncManifest(
                origin, "", m2,
                () -> null,
                null,
                (rel, dest, exp) -> false
            );
            check("F8: once unpinned, next sync cleans up old V1 directory while keeping V2",
                okCleanup && store.resolveFile(active1, "js/v1.js") == null
                    && store.resolveFile(active2, "js/v2.js") != null);

            // Part (b): openFileResponse opens FileInputStream BEFORE reading size -> deleted file returns null (404).
            File liveFile = new File(tmpDir, "asset.js");
            Files.write(liveFile.toPath(), "hello world".getBytes(StandardCharsets.UTF_8));
            OpenedFileResponse liveResp = KeepHttp.INSTANCE.openFileResponse(liveFile, "asset.js", null, false);
            check("F8: openFileResponse serves existing file with exact length",
                liveResp != null && liveResp.getPlan().getStatusCode() == 200
                    && liveResp.getPlan().getContentLength() == 11L
                    && "hello world".equals(new String(liveResp.getStream().readAllBytes(), StandardCharsets.UTF_8)));
            liveResp.getStream().close();

            liveFile.delete();
            check("F8: deleted file returns null (404) for both GET and HEAD, never 200 with 0 bytes",
                KeepHttp.INSTANCE.openFileResponse(liveFile, "asset.js", null, false) == null
                    && KeepHttp.INSTANCE.openFileResponse(liveFile, "asset.js", null, true) == null);
        } finally {
            deleteTree(tmpDir);
        }
    }

    private static void testFinding9SizeAuthorityAndSingleReset() throws Exception {
        KeepPlan kp = KeepPlan.INSTANCE;
        long mb = 1024L * 1024L;
        long gb = 1024L * mb;

        // Before first byte on disk: server's Content-Range total counts, even if metadata `bytes` differed.
        long effective0 = kp.effectiveKnownTotalBytes(10L * mb, 0L, false);
        check("F9: before first byte on disk, knownTotalBytes is 0 so server's size counts", effective0 == 0L);
        PieceRange firstReq = kp.nextPiece(0L, effective0);
        PieceHeaderVerdict vFirst = kp.checkPieceHeader(
            206, "bytes 0-" + (10L * mb + 499L) + "/" + (10L * mb + 500L), 10L * mb + 500L, firstReq, effective0);
        check("F9: approximate metadata bytes accepts server's actual total on piece 0",
            vFirst instanceof PieceHeaderVerdict.Accept
                && ((PieceHeaderVerdict.Accept) vFirst).getRange().getTotal() == 10L * mb + 500L);
        check("F9: room is re-checked with server's authoritative size before writing a byte",
            kp.shouldRecheckRoom(10L * mb, 50L * gb, 0L, false)
                && !kp.hasRoomFor(5L * gb, 50L * gb, 0L));

        // After bytes are on disk: different size means another file -> restart from 0 once, then fail (never ADDRESS).
        long effectiveAfter = kp.effectiveKnownTotalBytes(70L * mb, 32L * mb, true);
        check("F9: after bytes are on disk, knownTotalBytes is enforced", effectiveAfter == 70L * mb);
        PieceRange p1 = kp.nextPiece(32L * mb, effectiveAfter);
        check("F9: changed server total after bytes written returns SizeMismatch",
            kp.checkPieceHeader(206, "bytes " + (32L * mb) + "-" + (64L * mb - 1L) + "/" + (75L * mb), 32L * mb, p1, effectiveAfter)
                == PieceHeaderVerdict.SizeMismatch.INSTANCE);
        check("F9: first SizeMismatch restarts from byte 0 once; second SizeMismatch fails",
            kp.decideSizeMismatch(0) == SizeMismatchAction.RESTART_FROM_ZERO
                && kp.decideSizeMismatch(1) == SizeMismatchAction.FAIL
                && kp.decideSizeMismatch(2) == SizeMismatchAction.FAIL);

        // sizeResets persists in kept.json and never leaks to wire JSON.
        File tmpDir = Files.createTempDirectory("couch-f9-test").toFile();
        try {
            File keptFile = new File(tmpDir, "kept.json");
            KeptRecord rec = new KeptRecord(
                "movie-9", "f9", KeepState.WAITING, "https://cdn.example/f9.mkv",
                75L * mb, 0L, 1000L, false, "Nine", "2020", 0L, null, Collections.emptyMap(),
                null, null, null, null, null, Collections.emptyList(), true, null, null, Collections.emptyList(), 1
            );
            KeptStore.INSTANCE.writeFile(keptFile, Collections.singletonList(rec));
            List<KeptRecord> loaded = KeptStore.INSTANCE.readFile(keptFile);
            check("F9: sizeResets roundtrips through kept.json and stays hidden from wire JSON",
                loaded.size() == 1 && loaded.get(0).getSizeResets() == 1
                    && !KeptStore.INSTANCE.toWireJson(rec, null).contains("size_resets"));
        } finally {
            deleteTree(tmpDir);
        }
    }

    private static void testFinding10LateCleanupProtectsLiveAssets() {
        KeptRecord live = new KeptRecord(
            "movie-603", "f-new", KeepState.COMING, "https://media.example/new.mkv",
            100L, 0L, 1000L, false, "The Lantern Maker", "2021", 0L, null, Collections.emptyMap(),
            null, null, null, null, null, Collections.emptyList(), false,
            "movie-603-11223344.jpg", null, Collections.emptyList()
        );
        Set<String> inUse = KeptStore.INSTANCE.inUseAssetNames(
            Collections.singletonList(live),
            Collections.singletonList("movie-603-11223344.nl.vtt")
        );
        List<String> candidates = Arrays.asList(
            "movie-603-11223344.jpg",
            "movie-603-11223344.nl.vtt",
            "movie-603-11223344.wide.jpg"
        );
        List<String> safe = KeptStore.INSTANCE.filterDeletableAssets(candidates, inUse);
        check("F10: late cleanup skips assets owned by live record or active worker",
            Collections.singletonList("movie-603-11223344.wide.jpg").equals(safe));
        check("F10: when nothing references assets, all candidates are deletable",
            KeptStore.INSTANCE.filterDeletableAssets(candidates, Collections.emptySet()).size() == 3);
    }

    private static void testFinding11TransferRunnerGateNoDuplicates() {
        TransferRunnerGate gate = new TransferRunnerGate();
        Long r1 = gate.onHostAttached();
        check("F11: first host starts runner 1", r1 != null && r1.equals(gate.activeRunnerId()));

        // Runner 1 finishes its loop but has not entered finally yet.
        gate.onRunnerExitLoop(r1);
        check("F11: exiting loop keeps runner active until finally", r1.equals(gate.activeRunnerId()));

        // A new host attaches right before runner 1 enters finally -> MUST NOT spawn concurrent runner!
        check("F11: attaching host while runner 1 exits does not spawn duplicate runner",
            gate.onHostAttached() == null && r1.equals(gate.activeRunnerId()));

        // Runner 1 enters finally -> hands off cleanly to runner 2 for the newly attached host.
        Long r2 = gate.onRunnerFinally(r1);
        check("F11: runner 1 finally hands off cleanly to runner 2",
            r2 != null && !r2.equals(r1) && r2.equals(gate.activeRunnerId()));

        // Stale finally from runner 1 never clears runner 2.
        check("F11: stale runner 1 finally cannot clear active runner 2",
            gate.onRunnerFinally(r1) == null && r2.equals(gate.activeRunnerId()));
        check("F11: another attach while runner 2 active does not spawn runner 3",
            gate.onHostAttached() == null && r2.equals(gate.activeRunnerId()));

        // Runner 2 exits with no host attached -> clears active runner cleanly.
        gate.onRunnerExitLoop(r2);
        check("F11: runner 2 finally with no host clears active runner",
            gate.onRunnerFinally(r2) == null && gate.activeRunnerId() == null);
        Long r3 = gate.onHostAttached();
        check("F11: subsequent host starts fresh runner 3", r3 != null && !r3.equals(r2));
    }

    private static void testFinding12OnlyNotMeteredCountsAsWifi() throws Exception {
        KeepPlan kp = KeepPlan.INSTANCE;
        Pair<Boolean, Boolean> wifi = kp.classifyNetwork(true, false, true, false);
        Pair<Boolean, Boolean> tempUnmetered5g = kp.classifyNetwork(true, false, false, true);
        Pair<Boolean, Boolean> captive = kp.classifyNetwork(true, true, true, false);

        check("F12: NET_CAPABILITY_NOT_METERED counts as online + unmetered (Wi-Fi)",
            Boolean.TRUE.equals(wifi.getFirst()) && Boolean.TRUE.equals(wifi.getSecond()));
        check("F12: TEMPORARILY_NOT_METERED alone does NOT count as Wi-Fi (keeps WAITING/WIFI aligned with JobScheduler)",
            Boolean.TRUE.equals(tempUnmetered5g.getFirst()) && Boolean.FALSE.equals(tempUnmetered5g.getSecond()));
        check("F12: queueing on TEMPORARILY_NOT_METERED enters WIFI so user can allow mobile data",
            kp.initialQueuedState(tempUnmetered5g.getFirst(), tempUnmetered5g.getSecond(), false, 10L * 1024 * 1024 * 1024, 100L * 1024 * 1024)
                == KeepState.WIFI);
        check("F12: captive portal is offline and not unmetered",
            Boolean.FALSE.equals(captive.getFirst()) && Boolean.FALSE.equals(captive.getSecond()));
        byte[] nmBytes = readClassBytes(NetworkMonitor.class);
        check("F12: NetworkMonitor drops API 30 TEMPORARILY_NOT_METERED Build.VERSION branch",
            !containsAscii(nmBytes, "android/os/Build$VERSION"));
    }

    private static void testFinding13ServiceHostGateAndStartId() {
        ServiceHostGate gate = new ServiceHostGate();
        ServiceStartAction s1 = gate.onStartCommand(1);
        check("F13: first startId attaches host 1", s1 instanceof ServiceStartAction.AttachNew);
        long h1 = ((ServiceStartAction.AttachNew) s1).getHostId();

        // Host 1 finishes and posts stop runnable; before runnable runs, startId 2 arrives!
        check("F13: host 1 finish posts stop runnable once", gate.onHostFinished(h1) && !gate.onHostFinished(h1));
        ServiceStartAction s2 = gate.onStartCommand(2);
        check("F13: new startId while old host stopping attaches fresh host 2",
            s2 instanceof ServiceStartAction.AttachNew && ((ServiceStartAction.AttachNew) s2).getHostId() != h1);
        long h2 = ((ServiceStartAction.AttachNew) s2).getHostId();

        // Stale runnable from host 1 MUST be ignored so host 2 is not killed!
        check("F13: stale finishHost runnable from host 1 is ignored", gate.onStopRunnable(h1) == null);

        // Another startId while host 2 is running wakes existing host and advances startId.
        check("F13: startId 3 while host 2 active wakes existing",
            gate.onStartCommand(3) == ServiceStartAction.WakeExisting.INSTANCE);
        check("F13: host 2 finish stops with latest startId 3",
            gate.onHostFinished(h2) && Integer.valueOf(3).equals(gate.onStopRunnable(h2)));

        // Destroy clears active host so any queued runnable is ignored.
        long h3 = ((ServiceStartAction.AttachNew) gate.onStartCommand(4)).getHostId();
        check("F13: onDestroy returns active host and cancels pending runnable",
            Long.valueOf(h3).equals(gate.onDestroy()) && gate.onStopRunnable(h3) == null);
    }

    private static void testFinding14RenameToApi24SafeAndNoCrash() throws Exception {
        byte[] storeCls = readClassBytes(KeptStore.class);
        byte[] offlineCls = readClassBytes(OfflinePageFiles.class);
        check("F14: KeptStore has zero API 26+ java.nio.file / toPath bytecode references",
            !containsAscii(storeCls, "java/nio/file/Files")
                && !containsAscii(storeCls, "StandardCopyOption")
                && !containsAscii(storeCls, "toPath"));
        check("F14: OfflinePageFiles has zero API 26+ java.nio.file / toPath bytecode references",
            !containsAscii(offlineCls, "java/nio/file/Files")
                && !containsAscii(offlineCls, "StandardCopyOption")
                && !containsAscii(offlineCls, "toPath"));

        File tmpDir = Files.createTempDirectory("couch-f14-test").toFile();
        try {
            // Overwrite via renameTo works cleanly and leaves no .tmp behind.
            File keptFile = new File(tmpDir, "kept.json");
            Files.writeString(keptFile.toPath(), "[]\n", StandardCharsets.UTF_8);
            boolean okWrite = KeptStore.INSTANCE.writeFile(keptFile, Collections.emptyList());
            check("F14: KeptStore.writeFile overwrites cleanly via renameTo",
                okWrite && keptFile.isFile() && !new File(tmpDir, "kept.json.tmp").exists());

            // Unreplaceable target (non-empty directory) returns false without crashing and cleans up .tmp.
            File badTarget = new File(tmpDir, "blocked_kept.json");
            badTarget.mkdirs();
            Files.writeString(new File(badTarget, "keep").toPath(), "x", StandardCharsets.UTF_8);
            boolean failedSafely = !KeptStore.INSTANCE.writeFile(badTarget, Collections.emptyList());
            check("F14: KeptStore.writeFile never crashes when renameTo fails and cleans up .tmp",
                failedSafely && !new File(tmpDir, "blocked_kept.json.tmp").exists());

            // OfflinePageFiles.syncManifest does not crash when active.json cannot be replaced.
            File offRoot = new File(tmpDir, "offline");
            File badPointer = new File(offRoot, "active.json");
            badPointer.mkdirs();
            Files.writeString(new File(badPointer, "keep").toPath(), "x", StandardCharsets.UTF_8);
            byte[] html = "<html>ok</html>".getBytes(StandardCharsets.UTF_8);
            OfflinePageManifest m = OfflinePagePlan.INSTANCE.parseManifest(
                "{\"release\":1,\"files\":[{\"path\":\"index.html\",\"bytes\":" + html.length
                    + ",\"sha256\":\"" + KeepPlan.INSTANCE.sha256Hex(html) + "\"}]}");
            OfflinePageFiles offStore = new OfflinePageFiles(offRoot);
            boolean offSafe = !offStore.syncManifest("https://couch.example.net", "", m, (rel, dest, exp) -> {
                try {
                    Files.write(dest.toPath(), html);
                    return true;
                } catch (Exception e) { return false; }
            });
            check("F14: OfflinePageFiles.syncManifest never crashes when active.json swap fails",
                offSafe && !new File(offRoot, "active.json.tmp").exists());
        } finally {
            deleteTree(tmpDir);
        }
    }

    private static void testTrackPlan() {
        TrackPlan tp = TrackPlan.INSTANCE;

        // 1. Three text tracks, middle one unsupported: list keeps 0 and 2 (not 1); choose 2 works, choose 1 gives null.
        List<TrackGroupInfo> threeText = Arrays.asList(
            new TrackGroupInfo(TrackKind.TEXT, Collections.singletonList(true)),
            new TrackGroupInfo(TrackKind.TEXT, Collections.singletonList(false)),
            new TrackGroupInfo(TrackKind.TEXT, Collections.singletonList(true))
        );
        List<TrackEntry> listedText = tp.list(threeText, TrackKind.TEXT);
        check("text list skips unsupported middle track and keeps indices 0 and 2",
            listedText.size() == 2
                && listedText.get(0).getIndex() == 0 && "0:0".equals(listedText.get(0).getId())
                && listedText.get(1).getIndex() == 2 && "2:0".equals(listedText.get(1).getId()));
        TrackEntry textByIdx2 = tp.choose(threeText, TrackKind.TEXT, "2");
        check("choosing text by index 2 picks the third track",
            textByIdx2 != null && textByIdx2.getGroupIndex() == 2 && textByIdx2.getTrackIndex() == 0 && textByIdx2.getIndex() == 2);
        check("choosing unsupported text by index 1 gives nothing",
            tp.choose(threeText, TrackKind.TEXT, "1") == null);
        TrackEntry textById2 = tp.choose(threeText, TrackKind.TEXT, "2:0");
        check("choosing text by id 2:0 picks the third track",
            textById2 != null && textById2.getGroupIndex() == 2 && textById2.getTrackIndex() == 0 && textById2.getIndex() == 2);
        check("choosing unsupported text by id 1:0 gives nothing",
            tp.choose(threeText, TrackKind.TEXT, "1:0") == null);

        // Same three text tracks inside one multi-track group
        List<TrackGroupInfo> oneTextGroup = Collections.singletonList(
            new TrackGroupInfo(TrackKind.TEXT, Arrays.asList(true, false, true))
        );
        List<TrackEntry> listedOneGroup = tp.list(oneTextGroup, TrackKind.TEXT);
        check("multi-track text group skips unsupported middle track and keeps indices 0 and 2",
            listedOneGroup.size() == 2
                && listedOneGroup.get(0).getIndex() == 0 && "0:0".equals(listedOneGroup.get(0).getId())
                && listedOneGroup.get(1).getIndex() == 2 && "0:2".equals(listedOneGroup.get(1).getId()));
        TrackEntry oneGroupByIdx2 = tp.choose(oneTextGroup, TrackKind.TEXT, "2");
        TrackEntry oneGroupById2 = tp.choose(oneTextGroup, TrackKind.TEXT, "0:2");
        check("multi-track text group chooses supported 2 / 0:2 and refuses unsupported 1 / 0:1",
            oneGroupByIdx2 != null && oneGroupByIdx2.getTrackIndex() == 2
                && oneGroupById2 != null && oneGroupById2.getTrackIndex() == 2
                && tp.choose(oneTextGroup, TrackKind.TEXT, "1") == null
                && tp.choose(oneTextGroup, TrackKind.TEXT, "0:1") == null);

        // 2. Audio: an unsupported track stays in the list, but choosing it gives nothing.
        List<TrackGroupInfo> audioGroups = Arrays.asList(
            new TrackGroupInfo(TrackKind.AUDIO, Collections.singletonList(true)),
            new TrackGroupInfo(TrackKind.AUDIO, Collections.singletonList(false))
        );
        List<TrackEntry> listedAudio = tp.list(audioGroups, TrackKind.AUDIO);
        check("audio list keeps unsupported track too",
            listedAudio.size() == 2
                && listedAudio.get(0).getIndex() == 0 && "0:0".equals(listedAudio.get(0).getId())
                && listedAudio.get(1).getIndex() == 1 && "1:0".equals(listedAudio.get(1).getId()));
        TrackEntry audioOk = tp.choose(audioGroups, TrackKind.AUDIO, "0");
        check("choosing supported audio works; choosing unsupported audio by index or id gives nothing",
            audioOk != null && audioOk.getGroupIndex() == 0 && audioOk.getTrackIndex() == 0
                && tp.choose(audioGroups, TrackKind.AUDIO, "1") == null
                && tp.choose(audioGroups, TrackKind.AUDIO, "1:0") == null);

        // 3. Wrong ids give nothing and never throw.
        String[] badIds = { "", "x", "9:9", "-1", "0:7", "0:", "0:x", "0:0:0" };
        for (String bad : badIds) {
            check("bad id gives nothing without throwing: '" + bad + "'",
                tp.choose(threeText, TrackKind.TEXT, bad) == null
                    && tp.choose(audioGroups, TrackKind.AUDIO, bad) == null);
        }
        check("null id gives nothing without throwing",
            tp.choose(threeText, TrackKind.TEXT, null) == null);

        // 4. Mixed group order (video, audio, text, audio, text): per-kind indices and ids are right.
        List<TrackGroupInfo> mixed = Arrays.asList(
            new TrackGroupInfo(TrackKind.OTHER, Collections.singletonList(true)),
            new TrackGroupInfo(TrackKind.AUDIO, Collections.singletonList(true)),
            new TrackGroupInfo(TrackKind.TEXT, Collections.singletonList(true)),
            new TrackGroupInfo(TrackKind.AUDIO, Collections.singletonList(true)),
            new TrackGroupInfo(TrackKind.TEXT, Collections.singletonList(true))
        );
        List<TrackEntry> mixedAudio = tp.list(mixed, TrackKind.AUDIO);
        List<TrackEntry> mixedText = tp.list(mixed, TrackKind.TEXT);
        check("mixed order numbers audio tracks 0 and 1 at groups 1 and 3",
            mixedAudio.size() == 2
                && mixedAudio.get(0).getIndex() == 0 && "1:0".equals(mixedAudio.get(0).getId())
                && mixedAudio.get(1).getIndex() == 1 && "3:0".equals(mixedAudio.get(1).getId()));
        check("mixed order numbers text tracks 0 and 1 at groups 2 and 4",
            mixedText.size() == 2
                && mixedText.get(0).getIndex() == 0 && "2:0".equals(mixedText.get(0).getId())
                && mixedText.get(1).getIndex() == 1 && "4:0".equals(mixedText.get(1).getId()));
        TrackEntry pickedAudio = tp.choose(mixed, TrackKind.AUDIO, "1");
        TrackEntry pickedText = tp.choose(mixed, TrackKind.TEXT, "1");
        check("mixed order chooses right group by index and refuses wrong-kind ids",
            pickedAudio != null && "3:0".equals(pickedAudio.getId())
                && pickedText != null && "4:0".equals(pickedText.getId())
                && tp.choose(mixed, TrackKind.TEXT, "0:0") == null
                && tp.choose(mixed, TrackKind.TEXT, "1:0") == null
                && tp.choose(mixed, TrackKind.AUDIO, "2:0") == null);
    }

    public static void main(String[] args) throws Exception {
        testPlayPlan();
        testTrackPlan();
        testPlayableAddresses();
        testCouchDoor();
        testSettingsAndAddresses();
        testUpdateSchedule();
        testPermissionAndInstallPlan();
        testPhoneQuietUpdatePolicy();
        testPhoneBackgroundAndPipTable();
        testPipAspectRatioAndSeek();
        testMediaCard();
        testStillWatch();
        testSwapPlanAndCoordinator();
        testSwapBeginsAtACleanPicture();
        testWebViewChoice();
        testVoiceLogicAndGate();
        testKeepJsonAndStore();
        testKeepStatesPiecesRetriesConcurrencyAndRoom();
        testKeepFileNamesAndSniffing();
        testKeptHttpAndRange();
        testOfflinePageManifestRoutingAndSync();
        testFinding1UdtJobStanding();
        testFinding2WorkerOwnershipAndReplace();
        testFinding3QuietUpdateWaitsForActiveDownloads();
        testFinding5StorageTriStateAndFinalizeCheck();
        testFinding6StopAtEveryMomentRule();
        testFinding7GalleryDeleteRemovedEvent();
        testFinding8OfflinePagePinnedReleaseAndOpenFirst();
        testFinding9SizeAuthorityAndSingleReset();
        testFinding10LateCleanupProtectsLiveAssets();
        testFinding11TransferRunnerGateNoDuplicates();
        testFinding12OnlyNotMeteredCountsAsWifi();
        testFinding13ServiceHostGateAndStartId();
        testFinding14RenameToApi24SafeAndNoCrash();
        if (args.length == 5) {
            testRealApkVerification(
                new File(args[0]),
                new File(args[1]),
                new File(args[2]),
                new File(args[3]),
                new File(args[4])
            );
        }
        System.out.println("ALL " + passed + " JVM UNIT TESTS PASSED.");
    }
}
