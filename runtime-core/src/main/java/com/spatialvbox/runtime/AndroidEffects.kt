package com.spatialvbox.runtime

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.PowerManager
import android.util.Log
import org.json.JSONObject

/**
 * Carries out what the Rust core asks of the Android framework. Every snapshot has an `android`
 * section with the wanted state (hold locks or not, which mDNS service to advertise); this class
 * makes the platform match it and reports the result back. Wanted state is level-triggered, so
 * applying the same snapshot twice is harmless.
 */
class AndroidEffects(private val context: Context, private val report: (JSONObject) -> Unit) {
    private val wakeLock: PowerManager.WakeLock =
        context.getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "spatialvbox:core")
            .apply { setReferenceCounted(false) }
    // HIGH_PERF keeps Wi-Fi out of power save while the display is off. LOW_LATENCY only applies
    // to a foreground app with the screen on, which is the opposite of the headless case.
    @Suppress("DEPRECATION")
    private val wifiLock: WifiManager.WifiLock =
        context.applicationContext.getSystemService(WifiManager::class.java)
            .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "spatialvbox:core")
            .apply { setReferenceCounted(false) }
    private val nsd = context.getSystemService(NsdManager::class.java)

    private var mdnsWanted: String? = null
    private var mdnsListener: NsdManager.RegistrationListener? = null
    private var mdnsRegistered: String? = null
    private var mdnsError: String? = null
    private var lastStatus: String? = null

    @Synchronized
    fun apply(android: JSONObject) {
        setLock(android.optBoolean("hold_wake_lock"), wakeLock.isHeld, { wakeLock.acquire() }, { wakeLock.release() }, "wake lock")
        setLock(android.optBoolean("hold_wifi_lock"), wifiLock.isHeld, { wifiLock.acquire() }, { wifiLock.release() }, "wifi lock")
        setMdns(android.optJSONObject("mdns"))
        reportStatus()
    }

    @Synchronized
    fun release() {
        if (wakeLock.isHeld) wakeLock.release()
        if (wifiLock.isHeld) wifiLock.release()
        setMdns(null)
    }

    private fun setLock(wanted: Boolean, held: Boolean, acquire: () -> Unit, release: () -> Unit, name: String) {
        if (wanted == held) return
        if (wanted) acquire() else release()
        Log.i(TAG, "$name ${if (wanted) "acquired" else "released"}")
    }

    private fun setMdns(ad: JSONObject?) {
        val key = ad?.toString()
        if (key == mdnsWanted) return
        mdnsWanted = key
        mdnsListener?.let { runCatching { nsd.unregisterService(it) } }
        mdnsListener = null
        mdnsRegistered = null
        mdnsError = null
        if (ad == null) {
            Log.i(TAG, "mDNS advertisement withdrawn")
            return
        }
        val info = NsdServiceInfo().apply {
            serviceName = ad.optString("name")
            serviceType = ad.optString("service_type")
            port = ad.optInt("port")
        }
        val listener = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(registered: NsdServiceInfo) = mdnsResult(this, registered.serviceName, null)
            override fun onRegistrationFailed(failed: NsdServiceInfo, errorCode: Int) = mdnsResult(this, null, "error $errorCode")
            override fun onServiceUnregistered(unregistered: NsdServiceInfo) = Unit
            override fun onUnregistrationFailed(failed: NsdServiceInfo, errorCode: Int) = Unit
        }
        mdnsListener = listener
        runCatching { nsd.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener) }
            .onFailure { mdnsResult(listener, null, it.message ?: "registration failed") }
    }

    @Synchronized
    private fun mdnsResult(listener: NsdManager.RegistrationListener, name: String?, error: String?) {
        if (listener !== mdnsListener) return
        mdnsRegistered = name
        mdnsError = error
        Log.i(TAG, "mDNS ${if (name != null) "registered as '$name'" else "failed: $error"}")
        reportStatus()
    }

    private fun reportStatus() {
        val status = JSONObject()
            .put("wake_lock", wakeLock.isHeld)
            .put("wifi_lock", wifiLock.isHeld)
            .put("mdns_registered", mdnsRegistered ?: JSONObject.NULL)
            .put("mdns_error", mdnsError ?: JSONObject.NULL)
        if (status.toString() == lastStatus) return
        lastStatus = status.toString()
        report(status)
    }

    companion object {
        private const val TAG = CoreLink.TAG
    }
}
