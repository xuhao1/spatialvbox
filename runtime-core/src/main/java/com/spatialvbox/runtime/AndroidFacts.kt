package com.spatialvbox.runtime

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.display.DisplayManager
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.BatteryManager
import android.os.Handler
import android.os.HandlerThread
import android.os.PowerManager
import android.util.Log
import android.view.Display
import org.json.JSONArray
import org.json.JSONObject
import java.net.Inet4Address

/**
 * Reads platform facts that only the Android framework knows and forwards them to the Rust core:
 * display on/off, external power and battery level, USB connection, and network configuration.
 * It contains no policy.
 *
 * Display state is observed through three independent sources, because PUI 6.3.1 was seen
 * deferring broadcasts to third-party apps indefinitely (Stage 0, `INFINITE_DEFER`):
 *  - `broadcast`: ACTION_SCREEN_OFF / ACTION_SCREEN_ON, dynamically registered;
 *  - `display`:   DisplayManager.DisplayListener on the default display;
 *  - `poll`:      PowerManager.isInteractive, sampled once per second.
 * Each source reports independently; the core acts on the first one and records the others' lag.
 */
class AndroidFacts(private val context: Context, private val send: (op: String, args: JSONObject) -> Unit) {
    private val thread = HandlerThread("core-facts").apply { start() }
    private val handler = Handler(thread.looper)
    private val power = context.getSystemService(PowerManager::class.java)
    private val displays = context.getSystemService(DisplayManager::class.java)
    private val connectivity = context.getSystemService(ConnectivityManager::class.java)

    private val lastScreen = HashMap<String, Boolean>()
    private var lastBattery: String? = null
    private var pollCount = 0L
    private val networks = LinkedHashMap<Network, Pair<LinkProperties?, NetworkCapabilities?>>()
    private var defaultNetwork: Network? = null
    private var started = false

    private val screenReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            // A deferred broadcast can arrive long after the fact, so the action is only a hint:
            // report what is true now.
            val interactive = power.isInteractive
            Log.i(TAG, "signal broadcast ${intent.action} (isInteractive=$interactive)")
            reportScreen(interactive, "broadcast")
        }
    }

    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) = Unit
        override fun onDisplayRemoved(displayId: Int) = Unit
        override fun onDisplayChanged(displayId: Int) {
            if (displayId != Display.DEFAULT_DISPLAY) return
            val state = displays.getDisplay(displayId)?.state ?: return
            val on = state != Display.STATE_OFF && state != Display.STATE_DOZE && state != Display.STATE_DOZE_SUSPEND
            if (lastScreen["display"] != on) Log.i(TAG, "signal display state=$state on=$on")
            reportScreen(on, "display")
        }
    }

    private val defaultCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = onNetwork("default available") { defaultNetwork = network }
        override fun onLost(network: Network) = onNetwork("default lost") { if (defaultNetwork == network) defaultNetwork = null }
    }

    private val allCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onLost(network: Network) = onNetwork("lost") { networks.remove(network) }
        override fun onLinkPropertiesChanged(network: Network, link: LinkProperties) =
            onNetwork("link properties") { networks[network] = link to networks[network]?.second }
        override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) =
            onNetwork(null) { networks[network] = networks[network]?.first to capabilities }
    }

    private val pollTick = object : Runnable {
        override fun run() {
            reportScreen(power.isInteractive, "poll")
            if (pollCount++ % BATTERY_EVERY_N_POLLS == 0L) reportBattery()
            handler.postDelayed(this, POLL_INTERVAL_MS)
        }
    }

    fun start() = handler.post {
        if (started) return@post
        started = true
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
        }
        context.registerReceiver(screenReceiver, filter, null, handler)
        displays.registerDisplayListener(displayListener, handler)
        connectivity.registerDefaultNetworkCallback(defaultCallback, handler)
        // Without NOT_VPN the request also matches VPN networks, which may own the default route.
        val all = NetworkRequest.Builder().removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN).build()
        connectivity.registerNetworkCallback(all, allCallback, handler)
        pollTick.run()
    }

    fun stop() {
        handler.post {
            if (started) {
                runCatching { context.unregisterReceiver(screenReceiver) }
                displays.unregisterDisplayListener(displayListener)
                runCatching { connectivity.unregisterNetworkCallback(defaultCallback) }
                runCatching { connectivity.unregisterNetworkCallback(allCallback) }
            }
            handler.removeCallbacksAndMessages(null)
            thread.quitSafely()
        }
    }

    /** Sends every fact again, for a core that has just (re)started. */
    fun resend() = handler.post {
        lastScreen.clear()
        lastBattery = null
        reportScreen(power.isInteractive, "poll")
        reportBattery()
        sendNetworks("core connected")
    }

    private fun reportScreen(on: Boolean, source: String) {
        if (lastScreen.put(source, on) == on) return
        send("android_screen", JSONObject().put("on", on).put("source", source))
    }

    private fun reportBattery() {
        // Sticky intents are read without registering a receiver, so broadcast deferral does not apply.
        val battery = context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val plugType = battery?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0
        val level = battery?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
        val scale = battery?.getIntExtra(BatteryManager.EXTRA_SCALE, 100)?.takeIf { it > 0 } ?: 100
        val percent = if (level >= 0) level * 100 / scale else 100
        val usbState = context.registerReceiver(null, IntentFilter(ACTION_USB_STATE))
        val usb = plugType == BatteryManager.BATTERY_PLUGGED_USB || usbState?.getBooleanExtra("connected", false) == true
        val args = JSONObject().put("plugged", plugType != 0).put("percent", percent).put("usb", usb)
        if (args.toString() == lastBattery) return
        lastBattery = args.toString()
        Log.i(TAG, "power facts $args (plugType=$plugType)")
        send("android_battery", args)
    }

    private fun onNetwork(reason: String?, update: () -> Unit) {
        update()
        if (reason == null) return
        // Callbacks arrive in bursts while a network comes up; send one consolidated update.
        handler.removeCallbacks(networkFlush)
        pendingReason = reason
        handler.postDelayed(networkFlush, NETWORK_DEBOUNCE_MS)
    }

    private var pendingReason = ""
    private val networkFlush = Runnable { sendNetworks(pendingReason) }

    private fun sendNetworks(reason: String) {
        val list = JSONArray()
        for ((network, facts) in networks) {
            val link = facts.first ?: continue
            val capabilities = facts.second
            val vpn = capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true
            val transport = when {
                vpn -> "vpn"
                capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true -> "wifi"
                capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) == true -> "ethernet"
                capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true -> "cellular"
                else -> "other"
            }
            val gateway = link.routes.firstOrNull { route ->
                route.isDefaultRoute && route.gateway is Inet4Address && route.gateway?.isAnyLocalAddress != true
            }?.gateway?.hostAddress ?: ""
            list.put(
                JSONObject()
                    .put("iface", link.interfaceName ?: "")
                    .put("transport", transport)
                    .put("vpn", vpn)
                    .put("default", network == defaultNetwork)
                    .put("addrs", JSONArray(link.linkAddresses.map { "${it.address.hostAddress}/${it.prefixLength}" }))
                    .put("dns", JSONArray(link.dnsServers.mapNotNull { it.hostAddress }))
                    .put("domains", link.domains ?: "")
                    .put("gateway", gateway)
            )
        }
        Log.i(TAG, "network facts ($reason): $list")
        send("android_network", JSONObject().put("networks", list).put("reason", reason))
    }

    companion object {
        private const val TAG = CoreLink.TAG
        private const val POLL_INTERVAL_MS = 1_000L
        private const val BATTERY_EVERY_N_POLLS = 5L
        private const val NETWORK_DEBOUNCE_MS = 300L
        private const val ACTION_USB_STATE = "android.hardware.usb.action.USB_STATE"
    }
}
