package org.couch.shell

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean

data class NetworkSnapshot(
    val online: Boolean,
    val unmetered: Boolean,
)

/**
 * Tracks live internet availability and metered/unmetered state via ConnectivityManager.
 * Phones and tablets only; never constructed or registered on Android TV.
 *
 * Construction performs zero IPC or disk I/O so app startup stays unaffected.
 */
class NetworkMonitor(context: Context) {

    private val appCtx = context.applicationContext
    private val registered = AtomicBoolean(false)
    private val listeners = CopyOnWriteArrayList<(NetworkSnapshot, NetworkSnapshot) -> Unit>()

    @Volatile
    private var lastSnapshot: NetworkSnapshot? = null

    @Volatile
    private var cachedSnapshot: NetworkSnapshot? = null

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = refreshAndNotify()
        override fun onLost(network: Network) = refreshAndNotify()
        override fun onCapabilitiesChanged(network: Network, networkCapabilities: NetworkCapabilities) =
            refreshAndNotify()
    }

    /** Reads the live network snapshot from ConnectivityManager without blocking the caller. */
    fun snapshot(): NetworkSnapshot {
        val cm = appCtx.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            ?: return NetworkSnapshot(online = false, unmetered = false).also { cachedSnapshot = it }
        return try {
            val active = cm.activeNetwork
            val caps = active?.let { cm.getNetworkCapabilities(it) }
            val (online, unmetered) = KeepPlan.classifyNetwork(
                hasInternet = caps != null && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET),
                isCaptivePortal = caps != null && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_CAPTIVE_PORTAL),
                hasNotMetered = caps != null && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED),
            )
            NetworkSnapshot(online = online, unmetered = unmetered).also { cachedSnapshot = it }
        } catch (_: Exception) {
            NetworkSnapshot(online = false, unmetered = false).also { cachedSnapshot = it }
        }
    }

    /** Last observed snapshot without any IPC (safe on the main thread). */
    fun lastKnownSnapshot(): NetworkSnapshot? = cachedSnapshot ?: lastSnapshot

    fun isOnlineNow(): Boolean = snapshot().online

    /** Registers the default network callback once. Safe to call off the main thread. */
    fun ensureRegistered() {
        if (!registered.compareAndSet(false, true)) return
        val cm = appCtx.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        if (cm == null) {
            registered.set(false)
            return
        }
        lastSnapshot = snapshot()
        try {
            cm.registerDefaultNetworkCallback(callback)
        } catch (_: Exception) {
            registered.set(false)
        }
    }

    fun addListener(listener: (prev: NetworkSnapshot, next: NetworkSnapshot) -> Unit) {
        listeners.addIfAbsent(listener)
    }

    fun removeListener(listener: (prev: NetworkSnapshot, next: NetworkSnapshot) -> Unit) {
        listeners.remove(listener)
    }

    private fun refreshAndNotify() {
        val next = snapshot()
        val prev = lastSnapshot
        if (prev == next) return
        lastSnapshot = next
        val baseline = prev ?: next
        for (listener in listeners) {
            try {
                listener(baseline, next)
            } catch (_: Exception) {
                // Isolate listener failures.
            }
        }
    }
}
