//! Network attachment: the four WSL-2-style modes and the three orthogonal switches.
//!
//! [`NetAttachment`] is the seam between "what the user selected" and "what is opened on the
//! host". Under proot the guest shares the host network stack, so the modes are enforced at the
//! edges the core controls: which listeners PortGate opens, whether the loopback services run,
//! whether mDNS advertises, and what DNS / proxy configuration the guest is given. VM backends
//! will implement the same modes with virtio-net and a user-space NAT.
//!
//! [`plan`] is a pure function of the configuration and the network facts reported by Android,
//! so every mode and switch is unit-tested on the host.

use crate::cidr::{Cidr, PRIVATE_RANGES};
use crate::portgate::Listener;
use crate::ssh::DEFAULT_PORT;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetMode {
    /// Shares the headset's addresses; SSH is offered to the local network and over mDNS.
    Mirrored,
    /// Nothing is reachable from outside except explicitly forwarded ports.
    Nat,
    /// Like NAT on the local network, plus a user-space mesh VPN inside the guest.
    Mesh,
    /// Offline sandbox: no listeners, no DNS, no proxy.
    None,
}

impl NetMode {
    pub fn key(&self) -> &'static str {
        match self {
            NetMode::Mirrored => "mirrored",
            NetMode::Nat => "nat",
            NetMode::Mesh => "mesh",
            NetMode::None => "none",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyConfig {
    pub enabled: bool,
    /// HTTP(S) proxy URL, for example `http://127.0.0.1:7890`.
    pub http: String,
    /// SOCKS proxy URL, for example `socks5h://127.0.0.1:7891`. Optional.
    pub socks: String,
    /// Additional NO_PROXY entries.
    pub no_proxy_extra: Vec<String>,
}

/// A port forwarded from the local network to a loopback service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortRule {
    pub id: String,
    pub label: String,
    /// Port opened on the headset's network addresses.
    pub port: u16,
    /// Loopback port it forwards to (0 = same as `port`).
    #[serde(default)]
    pub target_port: u16,
    /// Source networks allowed to connect. Empty = the private ranges.
    #[serde(default)]
    pub allow: Vec<String>,
    pub enabled: bool,
}

impl PortRule {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty() || !self.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err("rule id must be letters, digits, '-' or '_'".into());
        }
        if self.port < 1024 {
            return Err("apps cannot listen on ports below 1024".into());
        }
        crate::cidr::parse_list(&self.allow).map(|_| ())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetConfig {
    pub mode: NetMode,
    /// Keep the guest's /etc/resolv.conf in step with the active Android network.
    pub dns_sync: bool,
    pub proxy: ProxyConfig,
    /// Keep loopback services reachable for `adb forward`, even in `None` mode.
    pub usb_bridge: bool,
    pub ssh_port: u16,
    pub mdns_name: String,
    /// Source networks allowed to reach SSH in Mirrored mode. Empty = the private ranges.
    pub mirrored_allow: Vec<String>,
    /// Forwarded ports. They are the whitelist of NAT mode and extra ports in Mirrored mode.
    pub rules: Vec<PortRule>,
    pub mesh_hostname: String,
}

impl Default for NetConfig {
    fn default() -> Self {
        NetConfig {
            mode: NetMode::Mirrored,
            dns_sync: true,
            proxy: ProxyConfig::default(),
            usb_bridge: true,
            ssh_port: DEFAULT_PORT,
            mdns_name: "SpatialVBox".into(),
            mirrored_allow: Vec::new(),
            rules: vec![
                PortRule { id: "ssh".into(), label: "SSH".into(), port: DEFAULT_PORT, target_port: 0, allow: Vec::new(), enabled: false },
                PortRule { id: "web".into(), label: "Web dev server".into(), port: 3000, target_port: 0, allow: Vec::new(), enabled: false },
            ],
            mesh_hostname: "spatialvbox".into(),
        }
    }
}

/// One Android network, as reported by the Kotlin glue from `ConnectivityManager`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AndroidNetwork {
    pub iface: String,
    /// `wifi`, `ethernet`, `cellular`, `vpn`, ...
    pub transport: String,
    pub vpn: bool,
    /// The system default network (the one app traffic uses).
    pub default: bool,
    /// Interface addresses in CIDR notation.
    pub addrs: Vec<String>,
    pub dns: Vec<String>,
    pub domains: String,
    /// IPv4 default gateway from Android `LinkProperties.routes`, if any.
    pub gateway: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AndroidNet {
    pub networks: Vec<AndroidNetwork>,
}

impl AndroidNet {
    pub fn default_network(&self) -> Option<&AndroidNetwork> {
        self.networks.iter().find(|network| network.default)
    }

    pub fn vpn_active(&self) -> bool {
        self.networks.iter().any(|network| network.vpn)
    }

    /// Addresses other machines on the local network can reach: every non-VPN interface
    /// address except IPv6 link-local ones (those need a scope to bind).
    pub fn lan_addresses(&self) -> Vec<IpAddr> {
        let mut out = Vec::new();
        for network in self.networks.iter().filter(|network| !network.vpn) {
            for cidr in network.addrs.iter().filter_map(|text| text.parse::<IfAddr>().ok()) {
                let usable = match cidr.addr {
                    IpAddr::V4(v4) => !v4.is_loopback(),
                    IpAddr::V6(v6) => !v6.is_loopback() && (v6.segments()[0] & 0xffc0) != 0xfe80,
                };
                if usable && !out.contains(&cidr.addr) {
                    out.push(cidr.addr);
                }
            }
        }
        out
    }

    /// On-link subnets of the non-VPN networks (for NO_PROXY).
    pub fn lan_subnets(&self) -> Vec<Cidr> {
        let mut out = Vec::new();
        for network in self.networks.iter().filter(|network| !network.vpn) {
            for addr in network.addrs.iter().filter_map(|text| text.parse::<IfAddr>().ok()) {
                if let Ok(cidr) = Cidr::new(addr.addr, addr.prefix) {
                    if !out.contains(&cidr) {
                        out.push(cidr);
                    }
                }
            }
        }
        out
    }
}

/// Interface address with its prefix length, keeping the host bits.
struct IfAddr {
    addr: IpAddr,
    prefix: u8,
}

impl std::str::FromStr for IfAddr {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let (addr, prefix) = text.split_once('/').ok_or(())?;
        Ok(IfAddr { addr: addr.parse().map_err(|_| ())?, prefix: prefix.parse().map_err(|_| ())? })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MdnsAd {
    pub name: String,
    pub service_type: String,
    pub port: u16,
}

/// Everything the supervisor must make true for the current configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetPlan {
    pub mode: NetMode,
    /// Where the L0 sshd listens; `None` = sshd is not running.
    pub sshd_listen: Option<SocketAddr>,
    pub listeners: Vec<Listener>,
    pub mdns: Option<MdnsAd>,
    /// New content of the guest's /etc/resolv.conf; `None` = leave the file alone.
    pub resolv_conf: Option<String>,
    /// Variables added to every guest session.
    pub guest_env: BTreeMap<String, String>,
    pub mesh: bool,
    /// Human-readable remarks for the control panel.
    pub notes: Vec<String>,
}

/// A port a mode exposes to other machines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exposure {
    pub rule: String,
    pub port: u16,
    pub target_port: u16,
    pub allow: Vec<Cidr>,
}

pub trait NetAttachment: Send + Sync {
    fn mode(&self) -> NetMode;
    /// Ports reachable from other machines, through PortGate.
    fn exposures(&self, config: &NetConfig) -> Vec<Exposure>;
    fn advertises_mdns(&self) -> bool {
        false
    }
    fn runs_mesh(&self) -> bool {
        false
    }
    /// Whether the guest may reach the outside world (DNS and proxy are configured).
    fn outbound(&self) -> bool {
        true
    }
    /// Whether loopback services (the L0 sshd) run.
    fn loopback_services(&self, _config: &NetConfig) -> bool {
        true
    }
}

fn private_ranges() -> Vec<Cidr> {
    PRIVATE_RANGES.iter().map(|text| text.parse().expect("built-in range")).collect()
}

fn allow_list(items: &[String]) -> Vec<Cidr> {
    match crate::cidr::parse_list(items) {
        Ok(list) if !list.is_empty() => list,
        _ => private_ranges(),
    }
}

fn rule_exposures(config: &NetConfig) -> Vec<Exposure> {
    config
        .rules
        .iter()
        .filter(|rule| rule.enabled)
        .map(|rule| Exposure {
            rule: rule.id.clone(),
            port: rule.port,
            target_port: if rule.target_port == 0 { rule.port } else { rule.target_port },
            allow: allow_list(&rule.allow),
        })
        .collect()
}

pub struct Mirrored;
pub struct Nat;
pub struct Mesh;
pub struct Offline;

impl NetAttachment for Mirrored {
    fn mode(&self) -> NetMode {
        NetMode::Mirrored
    }

    fn exposures(&self, config: &NetConfig) -> Vec<Exposure> {
        // SSH is always offered to the local network; user rules add further ports.
        let mut list = vec![Exposure {
            rule: "mirrored-ssh".into(),
            port: config.ssh_port,
            target_port: config.ssh_port,
            allow: allow_list(&config.mirrored_allow),
        }];
        list.extend(rule_exposures(config).into_iter().filter(|exposure| exposure.port != config.ssh_port));
        list
    }

    fn advertises_mdns(&self) -> bool {
        true
    }
}

impl NetAttachment for Nat {
    fn mode(&self) -> NetMode {
        NetMode::Nat
    }

    fn exposures(&self, config: &NetConfig) -> Vec<Exposure> {
        rule_exposures(config)
    }
}

impl NetAttachment for Mesh {
    fn mode(&self) -> NetMode {
        NetMode::Mesh
    }

    /// The mesh address is served by the user-space tunnel inside the guest, which reaches
    /// loopback services directly; the local network sees only the forwarded ports.
    fn exposures(&self, config: &NetConfig) -> Vec<Exposure> {
        rule_exposures(config)
    }

    fn runs_mesh(&self) -> bool {
        true
    }
}

impl NetAttachment for Offline {
    fn mode(&self) -> NetMode {
        NetMode::None
    }

    fn exposures(&self, _config: &NetConfig) -> Vec<Exposure> {
        Vec::new()
    }

    fn outbound(&self) -> bool {
        false
    }

    fn loopback_services(&self, config: &NetConfig) -> bool {
        config.usb_bridge
    }
}

pub fn attachment(mode: NetMode) -> Box<dyn NetAttachment> {
    match mode {
        NetMode::Mirrored => Box::new(Mirrored),
        NetMode::Nat => Box::new(Nat),
        NetMode::Mesh => Box::new(Mesh),
        NetMode::None => Box::new(Offline),
    }
}

pub fn plan(config: &NetConfig, android: &AndroidNet) -> NetPlan {
    let attachment = attachment(config.mode);
    let mut notes = Vec::new();
    let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);

    let sshd_listen = attachment.loopback_services(config).then(|| SocketAddr::new(loopback, config.ssh_port));
    if sshd_listen.is_none() {
        notes.push("SSH is off: offline mode without the USB bridge".into());
    }

    let lan = android.lan_addresses();
    let exposures = attachment.exposures(config);
    let mut listeners = Vec::new();
    for exposure in &exposures {
        for addr in &lan {
            listeners.push(Listener {
                rule: exposure.rule.clone(),
                bind: SocketAddr::new(*addr, exposure.port),
                target: SocketAddr::new(loopback, exposure.target_port),
                allow: exposure.allow.clone(),
            });
        }
    }
    if !exposures.is_empty() && lan.is_empty() {
        notes.push("no local network address to listen on".into());
    }
    if !listeners.is_empty() && android.vpn_active() {
        notes.push(
            "a VPN is active on the headset: local-network clients may not connect unless this app bypasses the VPN; the USB bridge always works"
                .into(),
        );
    }

    let mdns = (attachment.advertises_mdns() && sshd_listen.is_some() && !lan.is_empty()).then(|| MdnsAd {
        name: config.mdns_name.clone(),
        service_type: "_ssh._tcp".into(),
        port: config.ssh_port,
    });

    let mut guest_env = BTreeMap::from([("SVBOX_NET_MODE".to_string(), config.mode.key().to_string())]);
    let resolv_conf = if !attachment.outbound() {
        Some("# SpatialVBox: offline sandbox (network mode None)\n".to_string())
    } else if config.dns_sync {
        let content = android.default_network().and_then(resolv_conf);
        if content.is_none() {
            notes.push("dnsSync: the active network reports no usable DNS server".into());
        }
        content
    } else {
        None
    };
    if attachment.outbound() && config.proxy.enabled {
        match proxy_env(&config.proxy, android) {
            Ok(env) => guest_env.extend(env),
            Err(error) => notes.push(format!("autoProxy ignored: {error}")),
        }
    }

    NetPlan { mode: config.mode, sshd_listen, listeners, mdns, resolv_conf, guest_env, mesh: attachment.runs_mesh(), notes }
}

/// `/etc/resolv.conf` for the guest from one Android network's DNS configuration.
pub fn resolv_conf(network: &AndroidNetwork) -> Option<String> {
    // glibc cannot use scoped (link-local) IPv6 resolvers written with a zone id.
    let servers: Vec<&String> =
        network.dns.iter().filter(|server| !server.contains('%') && server.parse::<IpAddr>().is_ok()).collect();
    if servers.is_empty() {
        return None;
    }
    let mut text = format!("# Generated by SpatialVBox dnsSync from Android network {}\n", network.iface);
    for server in servers.iter().take(3) {
        text.push_str(&format!("nameserver {server}\n"));
    }
    let domains: Vec<&str> = network.domains.split([',', ' ']).filter(|domain| !domain.is_empty()).collect();
    if !domains.is_empty() {
        text.push_str(&format!("search {}\n", domains.join(" ")));
    }
    Some(text)
}

/// Synthesizes `/proc/net/route` for PRoot guests.
///
/// Android stores the default IPv4 route in per-network policy tables (e.g. `table 1015`) rather
/// than `RT_TABLE_MAIN`, so `/proc/net/route` has no `00000000` default gateway entry. Wine's
/// `nsiproxy.so` reads `/proc/net/route` directly to answer `iphlpapi` / `netprofm`
/// (`INetworkListManager::get_IsConnectedToInternet`), causing games on IPv4-only Wi-Fi to report
/// "No network connection available" even when sockets succeed.
pub fn proc_net_route(android: &AndroidNet, outbound: bool, kernel_route: &str) -> String {
    const DEFAULT_HEADER: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT";
    let mut lines = kernel_route.lines();
    let header = lines.next().filter(|l| l.starts_with("Iface")).unwrap_or(DEFAULT_HEADER);
    if !outbound {
        return format!("{header}\n");
    }
    let rows: Vec<&str> = lines.filter(|l| !l.trim().is_empty()).collect();
    let has_default = rows.iter().any(|row| {
        let mut cols = row.split_whitespace();
        matches!((cols.nth(1), cols.nth(5)), (Some("00000000"), Some("00000000")))
    });
    let mut out = String::from(header);
    out.push('\n');
    if !has_default {
        if let Some(net) = android.default_network() {
            let iface = net.iface.trim();
            if !iface.is_empty() {
                if let Ok(gw) = net.gateway.trim().parse::<std::net::Ipv4Addr>() {
                    if !gw.is_unspecified() {
                        let gw_hex = format!("{:08X}", u32::from_ne_bytes(gw.octets()));
                        out.push_str(&format!("{iface}\t00000000\t{gw_hex}\t0003\t0\t0\t600\t00000000\t0\t0\t0\n"));
                    }
                } else if net.vpn {
                    out.push_str(&format!("{iface}\t00000000\t00000000\t0001\t0\t0\t600\t00000000\t0\t0\t0\n"));
                }
            }
        }
    }
    for row in rows {
        out.push_str(row);
        out.push('\n');
    }
    out
}

pub fn validate_proxy_url(url: &str, schemes: &[&str]) -> Result<(), String> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| format!("'{url}' is not a URL"))?;
    if !schemes.contains(&scheme) {
        return Err(format!("'{scheme}://' is not supported here (use {})", schemes.join(", ")));
    }
    let authority = rest.split('/').next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let port = host_port.rsplit(':').next().unwrap_or("");
    if !host_port.contains(':') || port.parse::<u16>().is_err() {
        return Err(format!("'{url}' needs an explicit host:port"));
    }
    if url.chars().any(|c| c.is_whitespace() || c == '\'' || c == '"') {
        return Err("proxy URL must not contain spaces or quotes".into());
    }
    Ok(())
}

/// NO_PROXY: loopback, every private range, the on-link subnets and the user's extra entries.
pub fn no_proxy(extra: &[String], android: &AndroidNet) -> String {
    let mut items: Vec<String> =
        ["localhost", "127.0.0.1", "127.0.0.0/8", "::1", ".local", ".lan"].iter().map(|s| s.to_string()).collect();
    items.extend(PRIVATE_RANGES.iter().map(|s| s.to_string()));
    items.extend(android.lan_subnets().iter().map(|cidr| cidr.to_string()));
    items.extend(extra.iter().map(|item| item.trim().to_string()).filter(|item| !item.is_empty()));
    let mut seen = Vec::new();
    for item in items {
        if !seen.contains(&item) {
            seen.push(item);
        }
    }
    seen.join(",")
}

/// Proxy variables in both spellings (tools disagree on upper / lower case).
pub fn proxy_env(proxy: &ProxyConfig, android: &AndroidNet) -> Result<BTreeMap<String, String>, String> {
    let http = proxy.http.trim();
    let socks = proxy.socks.trim();
    if http.is_empty() && socks.is_empty() {
        return Err("no proxy URL configured".into());
    }
    if !http.is_empty() {
        validate_proxy_url(http, &["http", "https"])?;
    }
    if !socks.is_empty() {
        validate_proxy_url(socks, &["socks5", "socks5h", "socks4", "socks4a"])?;
    }
    let mut env = BTreeMap::new();
    let mut set = |name: &str, value: &str| {
        env.insert(name.to_uppercase(), value.to_string());
        env.insert(name.to_lowercase(), value.to_string());
    };
    if !http.is_empty() {
        set("http_proxy", http);
        set("https_proxy", http);
    }
    set("all_proxy", if socks.is_empty() { http } else { socks });
    set("no_proxy", &no_proxy(&proxy.no_proxy_extra, android));
    Ok(env)
}

/// Shell snippet exporting the guest environment, for login shells started outside the core
/// (`su -`, terminal multiplexers).
pub fn profile_script(env: &BTreeMap<String, String>) -> String {
    let mut text = String::from("# Generated by SpatialVBox from the current network mode. Edits are overwritten.\n");
    for (key, value) in env {
        text.push_str(&format!("export {key}='{}'\n", value.replace('\'', "'\\''")));
    }
    text
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MeshStatus {
    /// `Off`, `NotInstalled`, `Starting`, `NeedsLogin`, `Running`, `Stopped`, `Error`.
    pub state: String,
    pub detail: String,
    pub ips: Vec<String>,
    pub auth_url: String,
    pub hostname: String,
}

/// Interprets `tailscale status --json`.
pub fn parse_tailscale_status(json: &str) -> Result<MeshStatus, String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let backend = value["BackendState"].as_str().unwrap_or("");
    let state = match backend {
        "Running" => "Running",
        "NeedsLogin" | "NeedsMachineAuth" => "NeedsLogin",
        "Starting" | "NoState" => "Starting",
        "Stopped" => "Stopped",
        other => return Err(format!("unknown BackendState '{other}'")),
    };
    let ips = value["Self"]["TailscaleIPs"]
        .as_array()
        .map(|list| list.iter().filter_map(|ip| ip.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    Ok(MeshStatus {
        state: state.into(),
        detail: backend.into(),
        ips,
        auth_url: value["AuthURL"].as_str().unwrap_or("").into(),
        hostname: value["Self"]["HostName"].as_str().unwrap_or("").into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The headset as measured in Stage 0: Wi-Fi plus a full-tunnel VPN that is the default.
    fn headset() -> AndroidNet {
        AndroidNet {
            networks: vec![
                AndroidNetwork {
                    iface: "tun0".into(),
                    transport: "vpn".into(),
                    vpn: true,
                    default: true,
                    addrs: vec!["172.19.0.1/30".into()],
                    dns: vec!["172.19.0.2".into()],
                    domains: String::new(),
                    gateway: String::new(),
                },
                AndroidNetwork {
                    iface: "wlan0".into(),
                    transport: "wifi".into(),
                    vpn: false,
                    default: false,
                    addrs: vec!["192.168.31.194/24".into(), "fe80::1c2d:3eff:fe4f:5a6b/64".into()],
                    dns: vec!["192.168.31.1".into(), "fe80::1%wlan0".into()],
                    domains: "lan".into(),
                    gateway: "192.168.31.1".into(),
                },
            ],
        }
    }

    fn wifi_only() -> AndroidNet {
        let mut net = headset();
        net.networks.remove(0);
        net.networks[0].default = true;
        net
    }

    fn config(mode: NetMode) -> NetConfig {
        NetConfig { mode, ..NetConfig::default() }
    }

    #[test]
    fn mirrored_exposes_ssh_to_private_sources_and_advertises_mdns() {
        let plan = plan(&config(NetMode::Mirrored), &headset());
        assert_eq!(plan.sshd_listen, Some("127.0.0.1:8022".parse().unwrap()));
        assert_eq!(plan.listeners.len(), 1);
        let listener = &plan.listeners[0];
        assert_eq!(listener.bind, "192.168.31.194:8022".parse().unwrap());
        assert_eq!(listener.target, "127.0.0.1:8022".parse().unwrap());
        assert!(crate::cidr::allows(&listener.allow, "192.168.31.20".parse().unwrap()));
        assert!(!crate::cidr::allows(&listener.allow, "8.8.8.8".parse().unwrap()));
        assert_eq!(plan.mdns, Some(MdnsAd { name: "SpatialVBox".into(), service_type: "_ssh._tcp".into(), port: 8022 }));
        assert!(!plan.mesh);
        assert!(plan.notes.iter().any(|note| note.contains("VPN")));
        assert_eq!(plan.guest_env["SVBOX_NET_MODE"], "mirrored");
    }

    #[test]
    fn mirrored_never_binds_vpn_loopback_or_link_local_addresses() {
        let plan = plan(&config(NetMode::Mirrored), &headset());
        for listener in &plan.listeners {
            assert!(!listener.bind.ip().is_loopback());
            assert_ne!(listener.bind.ip().to_string(), "172.19.0.1");
            assert!(!listener.bind.ip().to_string().starts_with("fe80"));
        }
        assert!(plan.listeners.iter().all(|listener| !listener.bind.ip().is_unspecified()));
    }

    #[test]
    fn mirrored_source_list_can_be_narrowed() {
        let mut cfg = config(NetMode::Mirrored);
        cfg.mirrored_allow = vec!["192.168.31.0/24".into()];
        let plan = plan(&cfg, &headset());
        assert_eq!(plan.listeners[0].allow, vec!["192.168.31.0/24".parse().unwrap()]);
    }

    #[test]
    fn nat_exposes_nothing_until_a_port_is_whitelisted() {
        let mut cfg = config(NetMode::Nat);
        let closed = plan(&cfg, &headset());
        assert!(closed.listeners.is_empty());
        assert!(closed.mdns.is_none());
        assert_eq!(closed.sshd_listen, Some("127.0.0.1:8022".parse().unwrap()));
        assert_eq!(closed.guest_env["SVBOX_NET_MODE"], "nat");

        cfg.rules[1].enabled = true; // web, 3000
        cfg.rules[1].target_port = 5173;
        cfg.rules[1].allow = vec!["192.168.31.20/32".into()];
        let open = plan(&cfg, &headset());
        assert_eq!(open.listeners.len(), 1);
        assert_eq!(open.listeners[0].bind, "192.168.31.194:3000".parse().unwrap());
        assert_eq!(open.listeners[0].target, "127.0.0.1:5173".parse().unwrap());
        assert_eq!(open.listeners[0].allow, vec!["192.168.31.20/32".parse().unwrap()]);
        assert_eq!(open.listeners[0].rule, "web");
    }

    #[test]
    fn mirrored_adds_enabled_rules_without_duplicating_the_ssh_port() {
        let mut cfg = config(NetMode::Mirrored);
        cfg.rules[0].enabled = true; // ssh, same port as the built-in exposure
        cfg.rules[1].enabled = true;
        let plan = plan(&cfg, &wifi_only());
        let ports: Vec<u16> = plan.listeners.iter().map(|listener| listener.bind.port()).collect();
        assert_eq!(ports, vec![8022, 3000]);
        assert!(!plan.notes.iter().any(|note| note.contains("VPN")));
    }

    #[test]
    fn mesh_keeps_the_lan_closed_and_requests_the_tunnel() {
        let plan = plan(&config(NetMode::Mesh), &headset());
        assert!(plan.mesh);
        assert!(plan.listeners.is_empty());
        assert!(plan.mdns.is_none());
        assert!(plan.sshd_listen.is_some());
    }

    #[test]
    fn none_closes_everything_and_cuts_dns_and_proxy() {
        let mut cfg = config(NetMode::None);
        cfg.usb_bridge = false;
        cfg.proxy = ProxyConfig { enabled: true, http: "http://127.0.0.1:7890".into(), ..ProxyConfig::default() };
        cfg.rules[1].enabled = true;
        let plan = plan(&cfg, &headset());
        assert_eq!(plan.sshd_listen, None);
        assert!(plan.listeners.is_empty());
        assert!(plan.mdns.is_none());
        assert!(!plan.mesh);
        assert!(plan.resolv_conf.unwrap().starts_with("# SpatialVBox: offline sandbox"));
        assert!(!plan.guest_env.contains_key("HTTP_PROXY"));
        assert_eq!(plan.guest_env["SVBOX_NET_MODE"], "none");
    }

    #[test]
    fn none_with_usb_bridge_keeps_only_loopback_ssh() {
        let plan = plan(&config(NetMode::None), &headset());
        assert_eq!(plan.sshd_listen, Some("127.0.0.1:8022".parse().unwrap()));
        assert!(plan.listeners.is_empty());
        assert!(plan.mdns.is_none());
    }

    #[test]
    fn no_lan_address_means_no_listener_and_no_mdns() {
        let plan = plan(&config(NetMode::Mirrored), &AndroidNet::default());
        assert!(plan.listeners.is_empty());
        assert!(plan.mdns.is_none());
        assert!(plan.notes.iter().any(|note| note.contains("no local network address")));
        assert!(plan.resolv_conf.is_none());
    }

    #[test]
    fn dns_sync_follows_the_default_network() {
        let vpn = plan(&config(NetMode::Mirrored), &headset());
        assert_eq!(
            vpn.resolv_conf.unwrap(),
            "# Generated by SpatialVBox dnsSync from Android network tun0\nnameserver 172.19.0.2\n"
        );
        // Wi-Fi becomes the default network: the router's resolver and search domain appear and
        // the scoped link-local resolver is dropped.
        let wifi = plan(&config(NetMode::Mirrored), &wifi_only());
        assert_eq!(
            wifi.resolv_conf.unwrap(),
            "# Generated by SpatialVBox dnsSync from Android network wlan0\nnameserver 192.168.31.1\nsearch lan\n"
        );
    }

    #[test]
    fn dns_sync_off_leaves_resolv_conf_alone() {
        let mut cfg = config(NetMode::Nat);
        cfg.dns_sync = false;
        assert!(plan(&cfg, &headset()).resolv_conf.is_none());
    }

    #[test]
    fn resolv_conf_limits_servers_and_rejects_garbage() {
        let network = AndroidNetwork {
            iface: "wlan0".into(),
            dns: vec!["1.1.1.1".into(), "bogus".into(), "8.8.8.8".into(), "2606:4700:4700::1111".into(), "9.9.9.9".into()],
            ..AndroidNetwork::default()
        };
        let text = resolv_conf(&network).unwrap();
        assert_eq!(text.matches("nameserver").count(), 3);
        assert!(!text.contains("bogus") && !text.contains("9.9.9.9"));
        assert!(resolv_conf(&AndroidNetwork { dns: vec!["fe80::1%wlan0".into()], ..AndroidNetwork::default() }).is_none());
    }

    #[test]
    fn auto_proxy_sets_both_spellings_and_a_private_no_proxy() {
        let mut cfg = config(NetMode::Mirrored);
        cfg.proxy = ProxyConfig {
            enabled: true,
            http: "http://127.0.0.1:7890".into(),
            socks: "socks5h://127.0.0.1:7891".into(),
            no_proxy_extra: vec!["corp.example".into(), " ".into()],
        };
        let env = plan(&cfg, &headset()).guest_env;
        for name in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
            assert_eq!(env[name], "http://127.0.0.1:7890", "{name}");
        }
        assert_eq!(env["ALL_PROXY"], "socks5h://127.0.0.1:7891");
        assert_eq!(env["all_proxy"], "socks5h://127.0.0.1:7891");
        let no_proxy = &env["NO_PROXY"];
        assert_eq!(no_proxy, &env["no_proxy"]);
        for expected in ["localhost", "127.0.0.1", "::1", "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "192.168.31.0/24", ".local", "corp.example"] {
            assert!(no_proxy.split(',').any(|item| item == expected), "NO_PROXY lacks {expected}: {no_proxy}");
        }
        // The VPN's point-to-point subnet is not a local network.
        assert!(!no_proxy.contains("172.19.0.0/30"));
        assert!(!no_proxy.contains(",,") && !no_proxy.ends_with(','));
    }

    #[test]
    fn auto_proxy_http_only_and_socks_only() {
        let http = ProxyConfig { enabled: true, http: "http://10.0.0.2:3128".into(), ..ProxyConfig::default() };
        let env = proxy_env(&http, &AndroidNet::default()).unwrap();
        assert_eq!(env["ALL_PROXY"], "http://10.0.0.2:3128");
        let socks = ProxyConfig { enabled: true, socks: "socks5://127.0.0.1:1080".into(), ..ProxyConfig::default() };
        let env = proxy_env(&socks, &AndroidNet::default()).unwrap();
        assert!(!env.contains_key("HTTP_PROXY"));
        assert_eq!(env["all_proxy"], "socks5://127.0.0.1:1080");
    }

    #[test]
    fn auto_proxy_off_or_invalid_injects_nothing() {
        let off = plan(&config(NetMode::Mirrored), &headset());
        assert!(!off.guest_env.keys().any(|key| key.to_lowercase().contains("proxy")));

        let mut cfg = config(NetMode::Mirrored);
        cfg.proxy = ProxyConfig { enabled: true, http: "127.0.0.1:7890".into(), ..ProxyConfig::default() };
        let invalid = plan(&cfg, &headset());
        assert!(!invalid.guest_env.contains_key("HTTP_PROXY"));
        assert!(invalid.notes.iter().any(|note| note.starts_with("autoProxy ignored")));
    }

    #[test]
    fn proxy_urls_are_validated() {
        assert!(validate_proxy_url("http://127.0.0.1:7890", &["http", "https"]).is_ok());
        assert!(validate_proxy_url("http://user:pw@proxy.lan:8080/", &["http", "https"]).is_ok());
        assert!(validate_proxy_url("socks5://127.0.0.1:1080", &["http", "https"]).is_err());
        assert!(validate_proxy_url("http://127.0.0.1", &["http"]).is_err());
        assert!(validate_proxy_url("http://127.0.0.1:port", &["http"]).is_err());
        assert!(validate_proxy_url("http://127.0.0.1:1 ; rm -rf", &["http"]).is_err());
        assert!(proxy_env(&ProxyConfig { enabled: true, ..ProxyConfig::default() }, &AndroidNet::default()).is_err());
    }

    #[test]
    fn profile_script_quotes_values() {
        let env = BTreeMap::from([("A".to_string(), "it's".to_string()), ("B".to_string(), "plain".to_string())]);
        let script = profile_script(&env);
        assert!(script.contains("export A='it'\\''s'\n"));
        assert!(script.contains("export B='plain'\n"));
    }

    #[test]
    fn port_rules_are_validated() {
        let mut rule = NetConfig::default().rules[0].clone();
        assert!(rule.validate().is_ok());
        rule.port = 22;
        assert!(rule.validate().is_err());
        rule.port = 8080;
        rule.allow = vec!["not-a-cidr".into()];
        assert!(rule.validate().is_err());
        rule.allow.clear();
        rule.id = "bad id".into();
        assert!(rule.validate().is_err());
    }

    #[test]
    fn tailscale_status_is_interpreted() {
        let needs_login = r#"{"BackendState":"NeedsLogin","AuthURL":"https://login.tailscale.com/a/abc","Self":{"HostName":"spatialvbox","TailscaleIPs":null}}"#;
        let status = parse_tailscale_status(needs_login).unwrap();
        assert_eq!(status.state, "NeedsLogin");
        assert_eq!(status.auth_url, "https://login.tailscale.com/a/abc");
        assert!(status.ips.is_empty());

        let running = r#"{"BackendState":"Running","Self":{"HostName":"spatialvbox","TailscaleIPs":["100.101.102.103","fd7a:115c:a1e0::1"]}}"#;
        let status = parse_tailscale_status(running).unwrap();
        assert_eq!(status.state, "Running");
        assert_eq!(status.ips, vec!["100.101.102.103", "fd7a:115c:a1e0::1"]);
        assert_eq!(status.hostname, "spatialvbox");

        assert!(parse_tailscale_status("not json").is_err());
        assert!(parse_tailscale_status(r#"{"BackendState":"Weird"}"#).is_err());
    }

    #[test]
    fn config_roundtrips_and_tolerates_missing_fields() {
        let cfg = NetConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();
        assert_eq!(serde_json::from_str::<NetConfig>(&json).unwrap(), cfg);
        let partial: NetConfig = serde_json::from_str(r#"{"mode":"Nat"}"#).unwrap();
        assert_eq!(partial.mode, NetMode::Nat);
        assert_eq!(partial.ssh_port, 8022);
        assert!(partial.dns_sync);
    }

    #[test]
    fn proc_net_route_injects_android_default_gateway_and_strips_offline() {
        let kernel = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\nwlan0\t001FA8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n";
        let wifi = proc_net_route(&wifi_only(), true, kernel);
        let expected_gw = format!("{:08X}", u32::from_ne_bytes([192, 168, 31, 1]));
        assert!(wifi.contains(&format!("wlan0\t00000000\t{expected_gw}\t0003\t0\t0\t600\t00000000")), "{wifi}");
        assert!(wifi.contains("wlan0\t001FA8C0\t00000000"), "{wifi}");

        let vpn = proc_net_route(&headset(), true, kernel);
        assert!(vpn.contains("tun0\t00000000\t00000000\t0001\t0\t0\t600\t00000000"), "{vpn}");

        // Offline proof strips all routes so Wine sees no connectivity.
        let offline = proc_net_route(&wifi_only(), false, kernel);
        assert_eq!(offline.lines().count(), 1);
    }
}
