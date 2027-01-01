# Keep @JavascriptInterface annotations and every bridged method across CouchPlayerBridge and subclasses.
-keepattributes *Annotation*
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}
-keep public class org.couch.shell.CouchDoor {
    @android.webkit.JavascriptInterface <methods>;
}
-keep public class org.couch.shell.CouchPlayerBridge {
    @android.webkit.JavascriptInterface <methods>;
}
-keep public class org.couch.shell.CouchPhonePlayerBridge {
    @android.webkit.JavascriptInterface <methods>;
}

# Keep Application, Activity, BroadcastReceiver, and JobService entry points referenced from AndroidManifest.xml.
-keep public class org.couch.shell.CouchApp
-keep public class org.couch.shell.MainActivity
-keep public class org.couch.shell.UpdateInstallReceiver
-keep public class org.couch.shell.QuietUpdateJobService
