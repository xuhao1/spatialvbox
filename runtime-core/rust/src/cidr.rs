//! Source-network matching for PortGate and NO_PROXY generation.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Cidr {
    addr: IpAddr,
    prefix: u8,
}

impl Cidr {
    pub fn new(addr: IpAddr, prefix: u8) -> Result<Self, String> {
        let max = if addr.is_ipv4() { 32 } else { 128 };
        if prefix > max {
            return Err(format!("prefix /{prefix} is too long for {addr}"));
        }
        Ok(Cidr { addr: mask(addr, prefix), prefix })
    }

    pub fn addr(&self) -> IpAddr {
        self.addr
    }

    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    /// IPv4-mapped IPv6 peers (`::ffff:a.b.c.d`) are matched as IPv4.
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        match (self.addr, ip) {
            (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_)) => mask(ip, self.prefix) == self.addr,
            _ => false,
        }
    }
}

pub fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

fn mask(addr: IpAddr, prefix: u8) -> IpAddr {
    match addr {
        IpAddr::V4(v4) => {
            let bits = u32::from(v4);
            let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix as u32) };
            IpAddr::V4(Ipv4Addr::from(bits & mask))
        }
        IpAddr::V6(v6) => {
            let bits = u128::from(v6);
            let mask = if prefix == 0 { 0 } else { u128::MAX << (128 - prefix as u32) };
            IpAddr::V6(Ipv6Addr::from(bits & mask))
        }
    }
}

impl FromStr for Cidr {
    type Err = String;

    /// Accepts `10.0.0.0/8`, `fd00::/8` and bare addresses (treated as a single host).
    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (addr, prefix) = match text.split_once('/') {
            Some((addr, prefix)) => (addr, Some(prefix)),
            None => (text, None),
        };
        let addr: IpAddr = addr.parse().map_err(|_| format!("invalid address in '{text}'"))?;
        let prefix = match prefix {
            Some(prefix) => prefix.parse::<u8>().map_err(|_| format!("invalid prefix in '{text}'"))?,
            None if addr.is_ipv4() => 32,
            None => 128,
        };
        Cidr::new(addr, prefix)
    }
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

/// Private, link-local and carrier-grade NAT ranges: the default "local network" source set.
pub const PRIVATE_RANGES: &[&str] = &[
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "100.64.0.0/10",
    "fc00::/7",
    "fe80::/10",
];

pub fn parse_list(items: &[String]) -> Result<Vec<Cidr>, String> {
    items.iter().map(|item| item.parse()).collect()
}

pub fn allows(list: &[Cidr], ip: IpAddr) -> bool {
    list.iter().any(|cidr| cidr.contains(ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cidr(text: &str) -> Cidr {
        text.parse().unwrap()
    }

    #[test]
    fn parses_and_normalises() {
        assert_eq!(cidr("192.168.31.194/24").to_string(), "192.168.31.0/24");
        assert_eq!(cidr("10.1.2.3").to_string(), "10.1.2.3/32");
        assert_eq!(cidr("fd12:3456::1/48").to_string(), "fd12:3456::/48");
        assert_eq!(cidr(" 0.0.0.0/0 ").to_string(), "0.0.0.0/0");
    }

    #[test]
    fn rejects_malformed_input() {
        for bad in ["", "10.0.0.0/33", "fe80::/129", "10.0.0/8", "example.com", "10.0.0.0/x"] {
            assert!(bad.parse::<Cidr>().is_err(), "{bad} should not parse");
        }
    }

    #[test]
    fn matches_ipv4_boundaries() {
        let net = cidr("172.16.0.0/12");
        assert!(net.contains("172.16.0.0".parse().unwrap()));
        assert!(net.contains("172.31.255.255".parse().unwrap()));
        assert!(!net.contains("172.32.0.0".parse().unwrap()));
        assert!(!net.contains("172.15.255.255".parse().unwrap()));
        assert!(cidr("0.0.0.0/0").contains("8.8.8.8".parse().unwrap()));
        assert!(cidr("192.168.31.7/32").contains("192.168.31.7".parse().unwrap()));
        assert!(!cidr("192.168.31.7/32").contains("192.168.31.8".parse().unwrap()));
    }

    #[test]
    fn matches_ipv6_and_keeps_families_apart() {
        assert!(cidr("fe80::/10").contains("fe80::1234".parse().unwrap()));
        assert!(!cidr("fe80::/10").contains("2001:db8::1".parse().unwrap()));
        assert!(!cidr("0.0.0.0/0").contains("2001:db8::1".parse().unwrap()));
        assert!(!cidr("::/0").contains("10.0.0.1".parse().unwrap()));
    }

    #[test]
    fn ipv4_mapped_peers_match_ipv4_rules() {
        let mapped: IpAddr = "::ffff:192.168.31.20".parse().unwrap();
        assert!(cidr("192.168.0.0/16").contains(mapped));
        assert!(!cidr("10.0.0.0/8").contains(mapped));
    }

    #[test]
    fn private_ranges_cover_lan_but_not_public_addresses() {
        let list = parse_list(&PRIVATE_RANGES.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        for inside in ["192.168.31.20", "10.9.8.7", "172.20.1.1", "100.100.1.1", "169.254.3.3", "fd00::1", "fe80::1"] {
            assert!(allows(&list, inside.parse().unwrap()), "{inside}");
        }
        for outside in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "127.0.0.1", "2001:db8::1"] {
            assert!(!allows(&list, outside.parse().unwrap()), "{outside}");
        }
    }
}
