//! Local IPv4 interfaces: addresses to show on the Host screen and broadcast addresses
//! for discovery. Uses `getifaddrs` (Unix) / `GetAdaptersAddresses` (Windows) through
//! the `if-addrs` crate, so it works without a default route (offline LAN parties).

use std::net::Ipv4Addr;

/// One non-loopback IPv4 interface address (interfaces known to be down are skipped).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanAddr {
    pub interface: String,
    pub ip: Ipv4Addr,
    /// Directed broadcast address of the interface's subnet, if it has one.
    pub broadcast: Option<Ipv4Addr>,
}

/// All non-loopback IPv4 interface addresses, private (RFC 1918) ones first, then
/// other routable ones, link-local (169.254/16) last. Empty if enumeration fails.
pub fn lan_ipv4() -> Vec<LanAddr> {
    let ifaces = match if_addrs::get_if_addrs() {
        Ok(v) => v,
        Err(e) => {
            log::warn!("listing network interfaces: {e}");
            return Vec::new();
        }
    };
    let mut out: Vec<LanAddr> = ifaces
        .into_iter()
        .filter(|i| {
            !matches!(
                i.oper_status,
                if_addrs::IfOperStatus::Down | if_addrs::IfOperStatus::NotPresent
            )
        })
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) if !v4.ip.is_loopback() && !v4.ip.is_unspecified() => {
                Some(LanAddr {
                    interface: i.name,
                    ip: v4.ip,
                    broadcast: v4
                        .broadcast
                        .or_else(|| directed_broadcast(v4.ip, v4.netmask)),
                })
            }
            _ => None,
        })
        .collect();
    out.sort_by_key(|a| (rank(a.ip), a.ip));
    out.dedup_by_key(|a| a.ip);
    out
}

fn rank(ip: Ipv4Addr) -> u8 {
    if ip.is_private() {
        0
    } else if ip.is_link_local() {
        2
    } else {
        1
    }
}

/// `ip | !netmask`, or `None` for /31 and /32 networks (no broadcast).
pub fn directed_broadcast(ip: Ipv4Addr, netmask: Ipv4Addr) -> Option<Ipv4Addr> {
    let mask = u32::from(netmask);
    if mask.count_ones() >= 31 || mask.leading_ones() != mask.count_ones() {
        return None;
    }
    Some(Ipv4Addr::from(u32::from(ip) | !mask))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_from_netmask() {
        let b = |ip: [u8; 4], m: [u8; 4]| directed_broadcast(ip.into(), m.into());
        assert_eq!(
            b([192, 168, 1, 10], [255, 255, 255, 0]),
            Some([192, 168, 1, 255].into())
        );
        assert_eq!(
            b([10, 1, 2, 3], [255, 0, 0, 0]),
            Some([10, 255, 255, 255].into())
        );
        assert_eq!(
            b([172, 16, 5, 1], [255, 255, 252, 0]),
            Some([172, 16, 7, 255].into())
        );
        assert_eq!(b([10, 0, 0, 1], [255, 255, 255, 255]), None);
        assert_eq!(b([10, 0, 0, 1], [255, 255, 255, 254]), None);
        // Non-contiguous masks are invalid.
        assert_eq!(b([10, 0, 0, 1], [255, 0, 255, 0]), None);
    }

    #[test]
    fn lists_without_loopback_and_sorted() {
        let v = lan_ipv4();
        assert!(v.iter().all(|a| !a.ip.is_loopback()));
        let ranks: Vec<u8> = v.iter().map(|a| rank(a.ip)).collect();
        assert!(ranks.windows(2).all(|w| w[0] <= w[1]), "{v:?}");
    }
}
