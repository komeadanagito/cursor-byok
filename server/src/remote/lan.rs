//! Selects a private LAN address without following the default route into a VPN.
use std::net::Ipv4Addr;

pub(super) fn address() -> crate::Result<Ipv4Addr> {
    let interfaces = if_addrs::get_if_addrs()?;
    select(
        interfaces
            .iter()
            .filter(|i| i.is_oper_up() && !i.is_p2p())
            .filter_map(|i| {
                let std::net::IpAddr::V4(ip) = i.ip() else {
                    return None;
                };
                Some((i.name.as_str(), ip))
            }),
    )
    .ok_or_else(|| {
        crate::Error::Config("LAN pairing requires an active private IPv4 interface".into())
    })
}

fn select<'a>(interfaces: impl IntoIterator<Item = (&'a str, Ipv4Addr)>) -> Option<Ipv4Addr> {
    interfaces
        .into_iter()
        .filter(|(name, ip)| ip.is_private() && !name.starts_with("utun"))
        .min_by_key(|(name, _)| match *name {
            "en0" | "Wi-Fi" => 0,
            name if name.starts_with("wl") => 0,
            name if name.starts_with("en")
                || name.starts_with("eth")
                || name.starts_with("Ethernet") =>
            {
                1
            }
            _ => 2,
        })
        .map(|(_, ip)| ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_takes_priority_over_virtual_and_public_interfaces() {
        let wifi = Ipv4Addr::new(192, 168, 1, 7);
        let vpn = Ipv4Addr::new(10, 0, 0, 1);
        let public = Ipv4Addr::new(203, 0, 113, 2);
        assert_eq!(
            select([("utun4", vpn), ("bridge0", vpn), ("en0", wifi)]),
            Some(wifi)
        );
        assert_eq!(select([("utun4", vpn), ("en0", public)]), None);
    }
}
