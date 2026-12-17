package com.spatialvbox.app.control

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ControlPanelModelTest {
    @Test
    fun sshConfigAlwaysOffersUsbAndRescueHosts() {
        val config = ControlPanelModel.sshConfig(port = 8022, lanAddress = null, lanReachable = false)
        assertTrue(config.contains("Host spatialvbox-usb\n    HostName 127.0.0.1\n    Port 8022\n    User dev"))
        assertTrue(config.contains("Host spatialvbox-rescue\n    HostName 127.0.0.1\n    Port 8022\n    User rescue"))
        assertFalse(config.contains("Host spatialvbox\n"))
    }

    @Test
    fun sshConfigAddsLanHostOnlyWhenPortGateExposesSsh() {
        val closed = ControlPanelModel.sshConfig(8022, "192.168.31.194", lanReachable = false)
        assertFalse(closed.contains("192.168.31.194"))
        val open = ControlPanelModel.sshConfig(2222, "192.168.31.194", lanReachable = true)
        assertTrue(open.contains("Host spatialvbox\n    HostName 192.168.31.194\n    Port 2222\n    User dev"))
    }

    @Test
    fun usbForwardCommandsAreSortedAndDeduplicated() {
        assertEquals(
            listOf("adb forward tcp:3000 tcp:3000", "adb forward tcp:8022 tcp:8022"),
            ControlPanelModel.usbForwardCommands(listOf(8022, 3000, 8022)),
        )
        assertEquals(
            listOf("adb -s YOUR_DEVICE_SERIAL forward tcp:8022 tcp:8022"),
            ControlPanelModel.usbForwardCommands(listOf(8022), serial = "YOUR_DEVICE_SERIAL"),
        )
    }

    @Test
    fun durationsAndSizesAreHumanReadable() {
        assertEquals("15s", ControlPanelModel.duration(15_000))
        assertEquals("5m 0s", ControlPanelModel.duration(300_000))
        assertEquals("2h 5m", ControlPanelModel.duration(7_500_000))
        assertEquals("512 MB", ControlPanelModel.megabytes(512))
        assertEquals("3.0 GB", ControlPanelModel.megabytes(3072))
    }

    @Test
    fun snapshotFromTheCoreIsParsed() {
        val snapshot = CoreSnapshot.parse(SNAPSHOT)
        assertEquals("0.1.0-stage1", snapshot.version)
        assertEquals("Running", snapshot.runtime.guestState)
        assertEquals("Ubuntu 24.04.5 LTS", snapshot.runtime.guestOs)
        assertEquals("0-3", snapshot.runtime.coreCpus)
        assertTrue(snapshot.runtime.cpusetOk)
        assertFalse(snapshot.runtime.systemd)

        assertEquals(41L, snapshot.ram.guestMb)
        assertEquals(3072L, snapshot.ram.softMb)
        assertEquals("Normal", snapshot.ram.level)
        assertEquals(listOf("12 MB · /bin/bash -l"), snapshot.ram.top)

        val power = snapshot.power
        assertEquals("HeadlessRunning", power.state)
        assertEquals("SshLinger", power.reason)
        assertEquals("LaptopSleep", power.mode)
        assertEquals("SshLinger", power.timerKind)
        assertEquals(120_000L, power.timerRemainingMs)
        assertEquals(31.5, power.lastResumeMs!!, 0.001)
        assertTrue(power.wakeLockHeld)
        assertEquals(listOf("screen off · first: display · then poll +640 ms"), power.signals)
        assertEquals("Display off. Last SSH connection closed; sleeping in 2m 0s.", ControlPanelModel.powerStateSummary(power))

        val net = snapshot.net
        assertEquals("Mirrored", net.mode)
        assertTrue(net.dnsSync)
        assertEquals("nameserver 172.19.0.2\n", net.resolvConf)
        assertEquals(1, net.listeners.size)
        assertEquals("192.168.31.194:8022", net.listeners[0].bind)
        assertEquals(2L, net.listeners[0].denied)
        assertEquals("SpatialVBox", net.mdnsRegistered)
        assertEquals("", net.mdnsError)
        assertEquals(listOf(8022), net.usbPorts)
        assertEquals("web", net.rules[0].id)

        val ssh = snapshot.ssh
        assertTrue(ssh.running)
        assertEquals("127.0.0.1:8022", ssh.listen)
        assertEquals(1, ssh.keys.size)
        assertEquals(1, ssh.connections.size)
        assertEquals("Shell", ssh.connections[0].sessions[0].kind)
        assertEquals(listOf("Accepted publickey for dev"), ssh.log)
    }

    @Test
    fun missingSectionsParseToEmptyDefaults() {
        val snapshot = CoreSnapshot.parse("{}")
        assertEquals("", snapshot.runtime.guestState)
        assertNull(snapshot.ram.guestPssMb)
        assertNull(snapshot.power.lastResumeMs)
        assertNull(snapshot.power.timerKind)
        assertTrue(snapshot.net.listeners.isEmpty())
        assertEquals(8022, snapshot.ssh.port)
    }

    private companion object {
        val SNAPSHOT =
            """
            {"version":"0.1.0-stage1","uptime_ms":65000,
             "runtime":{"backend":"proot","guest_state":"Running","guest_detail":"","guest_os":"Ubuntu 24.04.5 LTS","frozen":false,
               "guest_procs":4,"l0_procs":3,"capabilities":{"systemd":false},
               "cpuset":{"core_cgroup":"/foreground","core_cpus":"0-3","guest_cpus":"0-3","ok":true}},
             "ram":{"guest_rss_mb":60,"guest_pss_mb":41,"l0_rss_mb":9,"core_rss_mb":3,"mem_available_mb":3100,
               "limits":{"soft_mb":3072,"hard_mb":5120},"level":"Normal","throttle_cycles":0,
               "top":[{"pid":7,"rss_mb":12,"name":"/bin/bash -l"}]},
             "power":{"state":"HeadlessRunning","reason":"SshLinger","effective_stay_awake":false,
               "config":{"mode":"LaptopSleep","auto_stay_awake_on_power":true,"ssh_deferral":true,"low_battery_pct":20,"grace_ms":15000,"ssh_linger_ms":300000},
               "inputs":{"screen_on":false,"desktop_attached":false,"plugged":false,"battery_pct":77,"ssh_sessions":0},
               "timer":{"kind":"SshLinger","remaining_ms":120000},
               "last_thaw":{"resume_latency_ms":31.5},
               "signal_log":[{"screen_on":false,"first_source":"display","confirmed_after_ms":{"poll":640}}],
               "history":[{"from":"GraceTimer","to":"HeadlessRunning","reason":"SshActive","cause":"Grace timer expired"}]},
             "net":{"config":{"mode":"Mirrored","dns_sync":true,"usb_bridge":true,"ssh_port":8022,
                 "proxy":{"enabled":false,"http":"","socks":""},
                 "rules":[{"id":"web","label":"Web dev server","port":3000,"target_port":0,"allow":[],"enabled":false}]},
               "notes":[],"resolv_conf":"nameserver 172.19.0.2\n","guest_env":{"SVBOX_NET_MODE":"mirrored"},
               "gate":[{"rule":"mirrored-ssh","bind":"192.168.31.194:8022","target":"127.0.0.1:8022","allow":["192.168.0.0/16"],
                 "listening":true,"accepted":1,"denied":2,"active":0,"error":null}],
               "mdns":{"name":"SpatialVBox","service_type":"_ssh._tcp","port":8022},
               "mesh":{"state":"Off","detail":"","ips":[],"auth_url":""},
               "lan_addresses":["192.168.31.194"],"vpn_active":true,"usb":{"connected":true,"ports":[8022]}},
             "ssh":{"running":true,"listen":"127.0.0.1:8022","port":8022,"host_key_fingerprint":"SHA256:abc","error":null,
               "keys":[{"key_type":"ssh-ed25519","comment":"laptop","fingerprint":"SHA256:def"}],
               "connections":[{"pid":900,"client":"127.0.0.1:50000","sessions":[{"pid":901,"target":"Guest","kind":"Shell","command":"","tty":"/dev/pts/0"}]}],
               "log":["1796537306341 Accepted publickey for dev"]},
             "android":{"status":{"wake_lock":true,"wifi_lock":true,"mdns_registered":"SpatialVBox","mdns_error":null}}}
            """.trimIndent()
    }
}
