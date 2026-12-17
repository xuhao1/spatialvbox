package com.spatialvbox.app.stage0.probes

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import com.spatialvbox.app.stage0.Gate
import com.spatialvbox.app.stage0.NetTestServers
import com.spatialvbox.app.stage0.Probe
import com.spatialvbox.app.stage0.ProbeOutcome
import com.spatialvbox.app.stage0.ProbeStatus
import java.net.HttpURLConnection
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.Proxy
import java.net.ServerSocket
import java.net.Socket
import java.net.URL

/** PSW-03: what the app sandbox sees of the host network, and what it may bind and reach. */
object NetProbes {
    /** Local ports commonly used by proxy clients; only checked for "is something listening". */
    private val proxyPorts = listOf(7890, 7891, 7897, 1080, 2080, 9090)
    private const val PUBLIC_HOST = "223.5.5.5"
    private const val PUBLIC_PORT = 443
    private const val HTTPS_URL = "https://www.gstatic.com/generate_204"

    private fun transports(caps: NetworkCapabilities?): String =
        buildList {
            if (caps == null) return "unknown"
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) add("WIFI")
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) add("VPN")
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) add("CELLULAR")
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) add("ETHERNET")
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_USB)) add("USB")
        }.joinToString("+").ifEmpty { "none" }

    private fun describe(cm: ConnectivityManager, network: Network): String {
        val caps = cm.getNetworkCapabilities(network)
        val link = cm.getLinkProperties(network)
        return "${link?.interfaceName} [${transports(caps)}] addrs=${link?.linkAddresses?.joinToString { it.toString() }} " +
            "dns=${link?.dnsServers?.joinToString { it.hostAddress.orEmpty() }} " +
            "privateDns=${link?.isPrivateDnsActive} proxy=${link?.httpProxy ?: "none"} " +
            "validated=${caps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)} " +
            "notVpn=${caps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)}"
    }

    @Suppress("DEPRECATION")
    private fun wifiNetwork(cm: ConnectivityManager): Network? =
        cm.allNetworks.firstOrNull {
            val caps = cm.getNetworkCapabilities(it)
            caps != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) && !caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
        }

    private val interfaces =
        Probe("net_interfaces", Gate.PSW03, "Interfaces, active network & DNS (dnsSync input)", auto = true) { context, _ ->
            val cm = context.getSystemService(ConnectivityManager::class.java)
            val details = mutableListOf<String>()
            NetworkInterface.getNetworkInterfaces().toList().filter { it.isUp }.forEach { nif ->
                val addresses = nif.inetAddresses.toList().joinToString { it.hostAddress.orEmpty().substringBefore('%') }
                details += "if ${nif.name} mtu=${nif.mtu} loopback=${nif.isLoopback} p2p=${nif.isPointToPoint} [$addresses]"
            }
            val active = cm.activeNetwork
            details += "active: " + (active?.let { describe(cm, it) } ?: "none")
            @Suppress("DEPRECATION")
            cm.allNetworks.filter { it != active }.forEach { details += "other:  ${describe(cm, it)}" }
            val activeCaps = active?.let { cm.getNetworkCapabilities(it) }
            val vpn = activeCaps?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true
            val link = active?.let { cm.getLinkProperties(it) }
            ProbeOutcome(
                if (active != null) ProbeStatus.PASS else ProbeStatus.WARN,
                "active ${link?.interfaceName} [${transports(activeCaps)}]${if (vpn) " — third-party VPN owns the default route" else ""}, " +
                    "DNS ${link?.dnsServers?.joinToString { it.hostAddress.orEmpty() }}",
                details,
            )
        }

    private fun connectMs(configure: (Socket) -> Unit = {}, host: String, port: Int, timeoutMs: Int = 3_000): String =
        try {
            Socket().use { socket ->
                configure(socket)
                val start = System.nanoTime()
                socket.connect(InetSocketAddress(host, port), timeoutMs)
                "connected in ${"%.1f".format((System.nanoTime() - start) / 1e6)}ms from ${socket.localAddress.hostAddress}"
            }
        } catch (e: Exception) {
            "failed: ${e.javaClass.simpleName} ${e.message}"
        }

    private fun httpsStatus(proxy: Proxy?): String =
        try {
            val start = System.nanoTime()
            val connection = (if (proxy != null) URL(HTTPS_URL).openConnection(proxy) else URL(HTTPS_URL).openConnection()) as HttpURLConnection
            connection.connectTimeout = 5_000
            connection.readTimeout = 5_000
            val code = connection.responseCode
            connection.disconnect()
            "HTTP $code in ${(System.nanoTime() - start) / 1_000_000}ms"
        } catch (e: Exception) {
            "failed: ${e.javaClass.simpleName} ${e.message}"
        }

    private val selfTest =
        Probe("net_sockets", Gate.PSW03, "Socket rights: loopback/LAN bind, outbound, proxy, DNS", auto = true) { context, _ ->
            val cm = context.getSystemService(ConnectivityManager::class.java)
            val details = mutableListOf<String>()

            // PortGate prerequisites: the sandbox may listen on loopback and on all interfaces.
            var loopbackOk = false
            runCatching {
                ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { server ->
                    Socket("127.0.0.1", server.localPort).use { client ->
                        server.accept().use { accepted ->
                            client.getOutputStream().write(42)
                            loopbackOk = accepted.getInputStream().read() == 42
                        }
                    }
                }
            }.onFailure { details += "loopback listener error: ${it.message}" }
            details += "bind 127.0.0.1:<ephemeral> + self connect: $loopbackOk"
            val wildcard = runCatching { ServerSocket(0, 1, InetAddress.getByName("0.0.0.0")).use { it.localPort } }
            details += "bind 0.0.0.0:<ephemeral>: ${wildcard.fold({ "ok (port $it)" }, { "failed ${it.message}" })}"
            val lowPort = runCatching { ServerSocket(22).use { it.localPort } }
            details += "bind :22 (privileged port): ${lowPort.fold({ "ok" }, { "refused (${it.message}) → SSH stays on 8022" })}"

            // Outbound: default route vs explicitly bound to Wi-Fi (bypassing a VPN if permitted).
            details += "outbound $PUBLIC_HOST:$PUBLIC_PORT via default network: ${connectMs(host = PUBLIC_HOST, port = PUBLIC_PORT)}"
            val wifi = wifiNetwork(cm)
            details += "outbound $PUBLIC_HOST:$PUBLIC_PORT bound to Wi-Fi network: " +
                (wifi?.let { network -> connectMs({ network.bindSocket(it) }, PUBLIC_HOST, PUBLIC_PORT) } ?: "no Wi-Fi network visible")

            // autoProxy input: is a local proxy listening, and does HTTPS work with and without it.
            val openProxyPorts = proxyPorts.filter { port ->
                runCatching { Socket().use { it.connect(InetSocketAddress("127.0.0.1", port), 300) } }.isSuccess
            }
            details += "local proxy ports listening on 127.0.0.1: ${openProxyPorts.ifEmpty { listOf("none") }}"
            details += "HTTPS $HTTPS_URL direct: ${httpsStatus(null)}"
            openProxyPorts.firstOrNull()?.let { port ->
                details += "HTTPS via HTTP proxy 127.0.0.1:$port: ${httpsStatus(Proxy(Proxy.Type.HTTP, InetSocketAddress("127.0.0.1", port)))}"
            }

            // dnsSync input: resolver behaviour as seen by the sandbox.
            for (host in listOf("ports.ubuntu.com", "www.baidu.com")) {
                val start = System.nanoTime()
                val resolved = runCatching { InetAddress.getAllByName(host).joinToString { it.hostAddress.orEmpty() } }
                details += "resolve $host: ${resolved.getOrElse { "failed ${it.message}" }} (${(System.nanoTime() - start) / 1_000_000}ms)"
            }

            ProbeOutcome(
                if (loopbackOk && wildcard.isSuccess) ProbeStatus.PASS else ProbeStatus.FAIL,
                "loopback+wildcard listeners ${if (loopbackOk && wildcard.isSuccess) "allowed" else "restricted"}; local proxy ports ${openProxyPorts.ifEmpty { listOf("none") }}",
                details,
            )
        }

    private val servers =
        Probe("net_servers", Gate.PSW03, "Mode test listeners (Mirrored / NAT gate / None)", auto = true) { _, _ ->
            val lines = NetTestServers.status()
            ProbeOutcome(
                ProbeStatus.INFO,
                if (NetTestServers.running) "listening on :8022 :8023 :8024 (+127.0.0.1:8122)" else "stopped (None mode)",
                lines,
            )
        }

    val all = listOf(interfaces, selfTest, servers)
}
