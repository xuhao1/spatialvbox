package com.spatialvbox.app.stage0

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.util.Log
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.atomic.AtomicInteger

/**
 * PSW-03 listeners that stand in for guest services so the four network modes can be exercised
 * from another machine before the real `NetManager` / `PortGate` exist (Stage 1):
 *
 *   :8022  0.0.0.0    "Mirrored" service, also advertised over mDNS as `_ssh._tcp`
 *   :8122  127.0.0.1  "NAT" guest service, reachable only through a gate
 *   :8023  0.0.0.0    gate -> :8122, private-LAN sources allowed
 *   :8024  0.0.0.0    gate -> :8122, loopback sources only (everything else is dropped)
 *
 * Stopping all of them is the "None" mode.
 */
object NetTestServers {
    const val MIRRORED_PORT = 8022
    const val NAT_GUEST_PORT = 8122
    const val GATE_LAN_PORT = 8023
    const val GATE_LOOPBACK_PORT = 8024
    const val MDNS_NAME = "SpatialVBox-Stage0"

    private val privateLan = listOf("127.0.0.0/8", "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16")
    private val loopbackOnly = listOf("127.0.0.0/8")

    private class Listener(val name: String, val socket: ServerSocket) {
        val accepted = AtomicInteger()
        val rejected = AtomicInteger()
        @Volatile var lastPeer: String = "-"
    }

    private val listeners = mutableListOf<Listener>()
    private var nsdManager: NsdManager? = null
    private var nsdListener: NsdManager.RegistrationListener? = null
    @Volatile private var mdnsState: String = "not registered"

    val running: Boolean @Synchronized get() = listeners.isNotEmpty()

    @Synchronized
    fun start(context: Context) {
        if (listeners.isNotEmpty()) return
        val any = InetAddress.getByName("0.0.0.0")
        val loopback = InetAddress.getByName("127.0.0.1")
        listen("mirrored", MIRRORED_PORT, any) { serveEcho("mirrored", it) }
        listen("nat-guest", NAT_GUEST_PORT, loopback) { serveEcho("nat-guest-service", it) }
        listen("gate-lan", GATE_LAN_PORT, any) { gate(it, privateLan) }
        listen("gate-loopback", GATE_LOOPBACK_PORT, any) { gate(it, loopbackOnly) }
        registerMdns(context)
    }

    @Synchronized
    fun stop() {
        listeners.forEach { runCatching { it.socket.close() } }
        listeners.clear()
        nsdListener?.let { listener -> runCatching { nsdManager?.unregisterService(listener) } }
        nsdListener = null
        mdnsState = "not registered"
    }

    @Synchronized
    fun status(): List<String> =
        if (listeners.isEmpty()) listOf("no listeners (None mode)")
        else listeners.map {
            "${it.name} ${it.socket.inetAddress.hostAddress}:${it.socket.localPort} accepted=${it.accepted.get()} " +
                "rejected=${it.rejected.get()} lastPeer=${it.lastPeer}"
        } + "mDNS _ssh._tcp '$MDNS_NAME': $mdnsState"

    /** Accepts connections on [port]; [handler] returns false when it refused the peer. */
    private fun listen(name: String, port: Int, address: InetAddress, handler: (Socket) -> Boolean) {
        val server =
            try {
                ServerSocket().apply {
                    reuseAddress = true
                    bind(InetSocketAddress(address, port))
                }
            } catch (e: Exception) {
                Log.w(Stage0Store.TAG, "listener $name failed to bind :$port", e)
                return
            }
        val listener = Listener(name, server)
        listeners += listener
        Thread({
            while (!server.isClosed) {
                val socket = try { server.accept() } catch (_: Exception) { break }
                listener.lastPeer = socket.inetAddress.hostAddress ?: "?"
                Thread({
                    val served = runCatching { handler(socket) }.getOrDefault(true)
                    (if (served) listener.accepted else listener.rejected).incrementAndGet()
                    if (!served) Log.i(Stage0Store.TAG, "$name: dropped ${listener.lastPeer}")
                    runCatching { socket.close() }
                }, "stage0-$name-conn").start()
            }
        }, "stage0-$name").start()
    }

    /** Sends a banner identifying the service, then echoes one line. */
    private fun serveEcho(service: String, socket: Socket): Boolean {
        socket.soTimeout = 5_000
        val out = socket.getOutputStream()
        out.write("SVBOX-STAGE0 $service peer=${socket.inetAddress.hostAddress}\n".toByteArray())
        out.flush()
        val line = socket.getInputStream().bufferedReader().readLine() ?: return true
        out.write("echo $line\n".toByteArray())
        out.flush()
        return true
    }

    /** Minimal PortGate: forwards to the loopback-only guest service when the source is allowed. */
    private fun gate(client: Socket, allowed: List<String>): Boolean {
        if (allowed.none { matches(client.inetAddress, it) }) return false
        Socket("127.0.0.1", NAT_GUEST_PORT).use { upstream ->
            val up = Thread {
                runCatching { client.getInputStream().copyTo(upstream.getOutputStream()) }
                runCatching { upstream.shutdownOutput() }
            }
            up.start()
            runCatching { upstream.getInputStream().copyTo(client.getOutputStream()) }
            up.join(5_000)
        }
        return true
    }

    private fun matches(address: InetAddress, cidr: String): Boolean {
        if (address !is Inet4Address) return false
        val (base, bits) = cidr.split('/').let { it[0] to it[1].toInt() }
        fun toInt(a: InetAddress) = a.address.fold(0) { acc, b -> (acc shl 8) or (b.toInt() and 0xff) }
        val mask = if (bits == 0) 0 else -1 shl (32 - bits)
        return (toInt(address) and mask) == (toInt(InetAddress.getByName(base)) and mask)
    }

    private fun registerMdns(context: Context) {
        val manager = context.getSystemService(NsdManager::class.java) ?: return
        val info = NsdServiceInfo().apply {
            serviceName = MDNS_NAME
            serviceType = "_ssh._tcp"
            port = MIRRORED_PORT
        }
        val listener =
            object : NsdManager.RegistrationListener {
                override fun onServiceRegistered(serviceInfo: NsdServiceInfo) { mdnsState = "registered as '${serviceInfo.serviceName}'" }
                override fun onRegistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) { mdnsState = "registration failed ($errorCode)" }
                override fun onServiceUnregistered(serviceInfo: NsdServiceInfo) { mdnsState = "unregistered" }
                override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) { mdnsState = "unregistration failed ($errorCode)" }
            }
        mdnsState = "registering"
        runCatching { manager.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener) }
            .onSuccess { nsdManager = manager; nsdListener = listener }
            .onFailure { mdnsState = "register threw ${it.javaClass.simpleName}" }
    }
}
