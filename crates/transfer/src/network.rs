//! Which addresses of this computer the phone can reach, and which devices may connect.

use std::net::Ipv4Addr;

/// An address of this computer and the network it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalNet {
    pub address: Ipv4Addr,
    pub netmask: Ipv4Addr,
}

impl LocalNet {
    /// Is this device in the same network?
    pub fn holds(&self, other: Ipv4Addr) -> bool {
        let mask = self.netmask.to_bits();
        other.to_bits() & mask == self.address.to_bits() & mask
    }

    /// The home networks this computer is in, the one it uses most first.
    pub fn list() -> Vec<Self> {
        let found = match if_addrs::get_if_addrs() {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(error = %e, "could not list the network addresses");
                return Vec::new();
            }
        };
        let nets = found.into_iter().filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => Some(Self { address: v4.ip, netmask: v4.netmask }),
            if_addrs::IfAddr::V6(_) => None,
        });
        usable(nets, main_address())
    }
}

/// Home networks only: not this computer itself, not the internet, and not a network with
/// room for one device (that is a VPN).
fn usable(nets: impl Iterator<Item = LocalNet>, main: Option<Ipv4Addr>) -> Vec<LocalNet> {
    let mut nets: Vec<LocalNet> =
        nets.filter(|n| n.address.is_private() && n.netmask.to_bits().count_ones() <= 30).collect();
    nets.sort_by_key(|n| (Some(n.address) != main, n.address.octets()[0] != 192));
    nets
}

/// The address the computer uses to go out. Asking for the way sends nothing.
fn main_address() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // An address kept free for examples (RFC 5737); nothing is sent to it.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) => Some(ip),
        std::net::IpAddr::V6(_) => None,
    }
}

/// An address a QR code may send the phone to: a home network, or this device itself (tests).
pub(crate) fn is_local(address: Ipv4Addr) -> bool {
    address.is_private() || address.is_loopback()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(address: &str, netmask: &str) -> LocalNet {
        LocalNet { address: address.parse().unwrap(), netmask: netmask.parse().unwrap() }
    }

    #[test]
    fn only_home_networks_and_the_main_one_first() {
        let all = [
            net("127.0.0.1", "255.0.0.0"),
            net("84.12.3.4", "255.255.255.0"),
            net("169.254.3.3", "255.255.0.0"),
            net("172.20.0.1", "255.255.240.0"),
            net("10.8.0.2", "255.255.255.255"),
            net("192.168.56.1", "255.255.255.0"),
            net("10.0.0.7", "255.255.255.0"),
        ];
        let addresses = |main: Option<&str>| -> Vec<String> {
            let main = main.map(|m| m.parse().unwrap());
            usable(all.into_iter(), main).iter().map(|n| n.address.to_string()).collect()
        };
        assert_eq!(addresses(Some("10.0.0.7")), ["10.0.0.7", "192.168.56.1", "172.20.0.1"]);
        assert_eq!(addresses(None), ["192.168.56.1", "172.20.0.1", "10.0.0.7"]);
    }

    #[test]
    fn only_devices_in_the_same_network() {
        let home = net("192.168.1.20", "255.255.255.0");
        assert!(home.holds("192.168.1.77".parse().unwrap()));
        assert!(!home.holds("192.168.2.77".parse().unwrap()));
        assert!(!home.holds("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn listing_the_addresses_of_this_computer_works() {
        assert!(LocalNet::list().iter().all(|n| n.address.is_private()));
    }
}
