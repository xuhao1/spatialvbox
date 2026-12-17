#!/usr/bin/env bash
# Real-device walk through NetManager and PortGate (PSW-07): the four network modes, the PortGate
# source allow-list, mDNS, dnsSync and autoProxy. The original network settings are restored.
#
#   tools/stage1/net-test.sh            (device: $STAGE1_SERIAL, default YOUR_DEVICE_SERIAL)
#
# The "other machine" is the adb shell on the headset connecting to the headset's own Wi-Fi
# address: the kernel delivers that locally with the Wi-Fi address as source, so PortGate sees a
# local-network peer. A real second machine cannot be used while a full-tunnel VPN is active on
# the headset (replies leave through the VPN; see docs/validation/stage0-report.md, PSW-03).
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SERIAL="${STAGE1_SERIAL:-YOUR_DEVICE_SERIAL}"
S1="$ROOT/tools/stage1/s1.py"
KEY="$ROOT/tools/stage1/.cache/testkey"
SSH=(ssh -p 8022 -i "$KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -o LogLevel=ERROR -o ConnectTimeout=5)

step() { printf '\n## %s  [%s]\n' "$1" "$(date +%T)"; }
flat() { tr -d '\n' | sed 's/  */ /g'; echo; }
LAN="$(adb -s "$SERIAL" shell "ip -4 -o addr show wlan0" | awk '{print $4}' | cut -d/ -f1 | tr -d '\r')"
# First bytes a TCP client receives from <port> on the Wi-Fi address (empty = closed or dropped).
probe() { adb -s "$SERIAL" shell "echo | nc -w 3 $LAN $1 2>&1 | head -c 21" | tr -d '\r\n'; }
show_probe() { local banner; banner="$(probe "$1")"; echo "connect $LAN:$1 from the headset shell -> '${banner:-<nothing: closed or dropped>}'"; }
gate() { "$S1" snapshot net.gate | python3 -c 'import json,sys
rows = json.load(sys.stdin)["net.gate"]
if not rows: print("PortGate listeners: none")
for r in rows:
    if ":" in r["bind"] and r["bind"].startswith("["): continue
    print("PortGate %s %s -> %s listening=%s accepted=%d denied=%d last_denied=%s allow=%s" % (r["rule"], r["bind"], r["target"], r["listening"], r["accepted"], r["denied"], r["last_denied"], ",".join(r["allow"])))'; }
mode() { "$S1" net_set "$@" >/dev/null; sleep 2; }

adb -s "$SERIAL" forward tcp:8022 tcp:8022 >/dev/null
ORIGINAL="$("$S1" snapshot net.config net.android)"
restore() {
  python3 - "$ORIGINAL" "$S1" <<'PY'
import json, subprocess, sys
saved, s1 = json.loads(sys.argv[1]), sys.argv[2]
config = saved["net.config"]
settings = {k: config[k] for k in ("mode", "dns_sync", "usb_bridge", "proxy", "mirrored_allow", "mdns_name", "ssh_port")}
subprocess.run([s1, "net_set", "--json", json.dumps(settings)], stdout=subprocess.DEVNULL)
for rule in config["rules"]:
    subprocess.run([s1, "rule_put", "--json", json.dumps({"rule": rule})], stdout=subprocess.DEVNULL)
subprocess.run([s1, "rule_del", "id=test-alt"], stdout=subprocess.DEVNULL)
subprocess.run([s1, "android_network", "--json", json.dumps({**saved["net.android"], "reason": "test restore"})], stdout=subprocess.DEVNULL)
PY
}
trap restore EXIT

echo "# NetManager and PortGate on $SERIAL ($(date '+%F %T %Z')); Wi-Fi address $LAN"
"$S1" snapshot net.vpn_active net.lan_addresses net.notes | flat

step "1. Mirrored (default): SSH offered to private sources, advertised over mDNS"
mode mode=Mirrored
gate; show_probe 8022; gate
"$S1" snapshot net.mdns android.status.mdns_registered ssh.listen | flat
echo "mDNS browse from the Mac (dns-sd -B _ssh._tcp, 4 s):"
(dns-sd -B _ssh._tcp local. > "$ROOT/tools/stage1/.cache/mdns.txt" 2>&1 &); sleep 4; pkill -f 'dns-sd -B _ssh._tcp'
grep -E 'Add|Rmv' "$ROOT/tools/stage1/.cache/mdns.txt" || echo "(nothing found)"

step "2. PortGate source allow-list: the same client is dropped once its network is not listed"
"$S1" net_set --json '{"mirrored_allow":["10.9.9.0/24"]}' >/dev/null; sleep 4
gate; show_probe 8022; gate
"$S1" net_set --json '{"mirrored_allow":[]}' >/dev/null; sleep 4
echo "allow-list reset to the private ranges:"; show_probe 8022

step "3. NAT: nothing reachable until a port is whitelisted; loopback (USB bridge) still works"
mode mode=Nat
gate; show_probe 8022
"$S1" snapshot net.mdns android.status.mdns_registered | flat
echo "USB bridge: $("${SSH[@]}" dev@127.0.0.1 'echo "ssh over adb forward ok, SVBOX_NET_MODE=$SVBOX_NET_MODE"' 2>&1)"
echo "whitelist: forward :8122 on the Wi-Fi address to loopback :8022, private sources only"
"$S1" rule_put --json '{"rule":{"id":"test-alt","label":"test forward","port":8122,"target_port":8022,"allow":[],"enabled":true}}' >/dev/null; sleep 3
gate; show_probe 8122; show_probe 8022
echo "same rule restricted to 10.9.9.0/24:"
"$S1" rule_put --json '{"rule":{"id":"test-alt","label":"test forward","port":8122,"target_port":8022,"allow":["10.9.9.0/24"],"enabled":true}}' >/dev/null; sleep 4
show_probe 8122; gate
"$S1" rule_del id=test-alt >/dev/null; sleep 2
echo "rule removed:"; show_probe 8122

step "4. Mesh: local network closed like NAT, user-space tailscaled lifecycle"
mode mode=Mesh; sleep 4
gate; "$S1" snapshot net.mesh | flat

step "5. None: offline sandbox"
mode mode=None
gate; show_probe 8022
"$S1" snapshot net.mdns ssh.running ssh.listen net.resolv_conf net.guest_env | flat
echo "with usbBridge on, loopback SSH stays for adb forward: $("${SSH[@]}" dev@127.0.0.1 'echo "SVBOX_NET_MODE=$SVBOX_NET_MODE; resolv.conf: $(cat /etc/resolv.conf)"' 2>&1)"
"$S1" net_set usb_bridge=false >/dev/null; sleep 3
"$S1" snapshot ssh.running ssh.listen net.notes | flat
"${SSH[@]}" dev@127.0.0.1 true >/dev/null 2>&1; echo "with usbBridge off: ssh over adb forward exits with $? (255 = no connection)"
adb -s "$SERIAL" shell "run-as com.spatialvbox.app ls -la files/core/run/" | sed 's/^/private control socket: /'
"$S1" net_set usb_bridge=true mode=Mirrored >/dev/null; sleep 4
echo "back to Mirrored: $("${SSH[@]}" dev@127.0.0.1 'echo ssh ok' 2>&1)"

step "6. dnsSync: guest /etc/resolv.conf follows the active Android network"
echo "real facts from ConnectivityManager:"; "$S1" snapshot net.android | python3 -c 'import json,sys
for n in json.load(sys.stdin)["net.android"]["networks"]: print("  %s transport=%s default=%s dns=%s" % (n["iface"], n["transport"], n["default"], n["dns"]))'
"${SSH[@]}" dev@127.0.0.1 'cat /etc/resolv.conf'
echo "simulated Wi-Fi switch (network facts injected through the debug socket): VPN gone, new Wi-Fi with other DNS"
"$S1" android_network --json '{"reason":"simulated wifi switch","networks":[{"iface":"wlan0","transport":"wifi","vpn":false,"default":true,"addrs":["'"$LAN"'/24"],"dns":["10.20.30.1","10.20.30.2"],"domains":"office.example"}]}' | flat
sleep 1; "${SSH[@]}" dev@127.0.0.1 'cat /etc/resolv.conf'
echo "dnsSync off: the file is left alone when the network changes again"
"$S1" net_set dns_sync=false >/dev/null
"$S1" android_network --json '{"reason":"simulated","networks":[{"iface":"wlan0","transport":"wifi","vpn":false,"default":true,"addrs":["'"$LAN"'/24"],"dns":["9.9.9.9"],"domains":""}]}' >/dev/null
sleep 1; "${SSH[@]}" dev@127.0.0.1 'grep nameserver /etc/resolv.conf'
echo "dnsSync on again, real facts restored:"
"$S1" net_set dns_sync=true >/dev/null
python3 -c 'import json,sys; print(json.dumps({**json.loads(sys.argv[1])["net.android"], "reason": "restore real facts"}))' "$ORIGINAL" | xargs -0 "$S1" android_network --json >/dev/null
sleep 1; "${SSH[@]}" dev@127.0.0.1 'cat /etc/resolv.conf'

step "7. autoProxy: custom HTTP + SOCKS proxy and generated NO_PROXY in every guest session"
"$S1" net_set --json '{"proxy":{"enabled":true,"http":"http://127.0.0.1:7890","socks":"socks5h://127.0.0.1:7890","no_proxy_extra":["corp.example"]}}' >/dev/null; sleep 1
"${SSH[@]}" dev@127.0.0.1 'env | grep -i _proxy | sort; echo "login shells get the same from /etc/profile.d:"; grep -c export /etc/profile.d/spatialvbox-net.sh'
echo "invalid URL is rejected:"; "$S1" net_set --json '{"proxy":{"enabled":true,"http":"127.0.0.1:7890"}}' 2>&1 | tail -n 1
echo "proxy off:"
"$S1" net_set --json '{"proxy":{"enabled":false,"http":"http://127.0.0.1:7890","socks":""}}' >/dev/null; sleep 1
"${SSH[@]}" dev@127.0.0.1 'env | grep -ci _proxy'

step "Restoring the original network settings"
restore; trap - EXIT; sleep 3
"$S1" snapshot net.config.mode net.config.dns_sync net.config.usb_bridge net.config.proxy.enabled net.config.mirrored_allow | flat
gate
