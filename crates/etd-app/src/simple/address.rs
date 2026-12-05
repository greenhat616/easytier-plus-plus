//! Simple-mode IPv4 projection and validation. Unedited professional values
//! round-trip exactly; newly entered addresses must describe a usable host.
use std::net::Ipv4Addr;

use etd_contract::{NetworkSpec, v1::network_spec::Ipv4};

/// EasyTier's bootstrap subnet when no explicit DHCP seed is configured.
pub const DEFAULT_SUBNET: &str = "10.126.126.0/24";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Configured IPv4 mode, not the observed address or connection state.
pub enum AddressMode {
    Automatic,
    Fixed,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Exact contract projection of the two IPv4 settings. Only `configure`
/// constructs new settings; `from_spec` preserves existing presence.
pub struct RoomAddress {
    ipv4: Option<Ipv4>,
    dhcp_subnet: Option<String>,
}

impl Default for RoomAddress {
    fn default() -> Self {
        Self {
            ipv4: Some(Ipv4::Dhcp(true)),
            dhcp_subnet: None,
        }
    }
}

impl RoomAddress {
    /// Project the stored address settings without interpreting absence as DHCP.
    pub fn from_spec(spec: &NetworkSpec) -> Self {
        Self {
            ipv4: spec.ipv4.clone(),
            dhcp_subnet: spec.dhcp_ipv4_cidr.clone(),
        }
    }

    pub(super) fn write_spec(&self, spec: &mut NetworkSpec) {
        spec.ipv4.clone_from(&self.ipv4);
        spec.dhcp_ipv4_cidr.clone_from(&self.dhcp_subnet);
    }

    /// The stored allocation mode; not inferred from current node addresses.
    pub fn mode(&self) -> AddressMode {
        match self.ipv4 {
            Some(Ipv4::Dhcp(true)) => AddressMode::Automatic,
            Some(Ipv4::Ipv4Cidr(_)) => AddressMode::Fixed,
            _ => AddressMode::Disabled,
        }
    }

    /// The fixed address without its prefix, or an empty string in other modes.
    pub fn fixed_ip(&self) -> &str {
        match &self.ipv4 {
            Some(Ipv4::Ipv4Cidr(cidr)) => cidr.split('/').next().unwrap_or_default(),
            _ => "",
        }
    }

    /// The form's subnet: derived from the fixed CIDR, the DHCP seed, or the default.
    pub fn subnet(&self) -> String {
        if let Some(Ipv4::Ipv4Cidr(cidr)) = &self.ipv4
            && let Some((ip, prefix)) = parse_cidr(cidr)
        {
            return format!(
                "{}/{}",
                Ipv4Addr::from(u32::from(ip) & mask(prefix)),
                prefix
            );
        }
        self.dhcp_subnet
            .as_deref()
            .unwrap_or(DEFAULT_SUBNET)
            .to_owned()
    }

    /// Validate user-entered fields within the simple-mode subnet bounds.
    /// A default automatic seed remains absent on the wire so older hosts
    /// retain their existing defaults.
    pub fn configure(mode: AddressMode, ip: &str, subnet: &str) -> Result<Self, AddressError> {
        if mode == AddressMode::Disabled {
            return Ok(Self {
                ipv4: None,
                dhcp_subnet: None,
            });
        }
        let subnet = subnet.trim();
        let (network, prefix) = parse_cidr(subnet).ok_or(AddressError::InvalidSubnet)?;
        let mask = mask(prefix);
        let bits = u32::from(network);
        if prefix > 30 || bits & !mask != 0 {
            return Err(AddressError::InvalidSubnet);
        }
        // An invitation is remote input, and the selected subnet can affect
        // local routes. Simple mode accepts only private/shared-address space
        // and excludes overly broad networks. A /16 or narrower network that
        // starts inside one of these ranges lies entirely within that range.
        let [a, b, _, _] = network.octets();
        let shared_address_space = a == 100 && (64..=127).contains(&b);
        if prefix < 16 || !(network.is_private() || shared_address_space) {
            return Err(AddressError::UnsupportedSubnet);
        }
        if mode == AddressMode::Automatic {
            let subnet = format!("{network}/{prefix}");
            return Ok(Self {
                ipv4: Some(Ipv4::Dhcp(true)),
                dhcp_subnet: (subnet != DEFAULT_SUBNET).then_some(subnet),
            });
        }
        let ip: Ipv4Addr = ip.trim().parse().map_err(|_| AddressError::InvalidIp)?;
        let address = u32::from(ip);
        if address & mask != bits {
            return Err(AddressError::OutsideSubnet);
        }
        if address == bits || address == bits | !mask {
            return Err(AddressError::ReservedAddress);
        }
        Ok(Self {
            ipv4: Some(Ipv4::Ipv4Cidr(format!("{ip}/{prefix}"))),
            dhcp_subnet: None,
        })
    }

    /// Share only the network, not this device's address. Professional-only
    /// subnets outside the simple-mode bounds are not exported as seeds.
    pub(super) fn invitation_subnet(&self) -> Option<String> {
        if self.mode() == AddressMode::Disabled {
            return None;
        }
        let subnet = self.subnet();
        Self::configure(AddressMode::Automatic, "", &subnet)
            .ok()
            .map(|_| subnet)
    }
}

/// Typed input failures; never retain the user's raw input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    #[error("invalid IPv4 network or prefix")]
    InvalidSubnet,
    #[error("subnet must be private or shared IPv4 space with a prefix from 16 to 30")]
    UnsupportedSubnet,
    #[error("invalid fixed IPv4 address")]
    InvalidIp,
    #[error("fixed address is outside the subnet")]
    OutsideSubnet,
    #[error("fixed address is the subnet's network or broadcast address")]
    ReservedAddress,
}

fn parse_cidr(text: &str) -> Option<(Ipv4Addr, u8)> {
    let (ip, prefix) = text.split_once('/')?;
    let prefix = prefix.parse().ok()?;
    (prefix <= 32).then_some((ip.parse().ok()?, prefix))
}

fn mask(prefix: u8) -> u32 {
    u32::MAX.checked_shl(u32::from(32 - prefix)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simple::SimpleView;

    #[test]
    fn validates_ipv4_and_subnet_boundaries() {
        use AddressError as E;
        for subnet in [
            "10.20.0.0",
            "10.20.0.1/24",
            "10.20.0.0/33",
            "10.20.0.0/31",
            "::/24",
        ] {
            assert_eq!(
                RoomAddress::configure(AddressMode::Automatic, "", subnet),
                Err(E::InvalidSubnet)
            );
        }
        for (ip, expected) in [
            ("not an IP", E::InvalidIp),
            ("10.20.1.5", E::OutsideSubnet),
            ("10.20.0.0", E::ReservedAddress),
            ("10.20.0.255", E::ReservedAddress),
        ] {
            assert_eq!(
                RoomAddress::configure(AddressMode::Fixed, ip, "10.20.0.0/24"),
                Err(expected)
            );
        }
        assert!(RoomAddress::configure(AddressMode::Fixed, "10.20.0.2", "10.20.0.0/30").is_ok());
        for subnet in [
            "0.0.0.0/0",
            "0.0.0.0/1",
            "8.8.8.0/24",
            "10.20.0.0/15",
            "100.128.0.0/16",
            "172.32.0.0/16",
        ] {
            assert_eq!(
                RoomAddress::configure(AddressMode::Automatic, "", subnet),
                Err(E::UnsupportedSubnet)
            );
            assert_eq!(
                RoomAddress::configure(AddressMode::Fixed, "10.20.0.5", subnet),
                Err(E::UnsupportedSubnet)
            );
        }
        for subnet in [
            "10.20.0.0/16",
            "172.16.0.0/16",
            "192.168.0.0/16",
            "100.64.0.0/16",
            "100.127.255.252/30",
        ] {
            assert!(RoomAddress::configure(AddressMode::Automatic, "", subnet).is_ok());
        }
    }

    #[test]
    fn creates_and_merges_each_mode_without_leaking_the_other_mode() {
        let mut view = SimpleView::new_room("room".into(), "computer".into());
        let (default, _) = view.create_spec(None);
        assert_eq!(default.ipv4, Some(Ipv4::Dhcp(true)));
        assert_eq!(default.dhcp_ipv4_cidr, None);

        view.address = RoomAddress::configure(AddressMode::Automatic, "", "10.20.0.0/24").unwrap();
        let (automatic, _) = view.create_spec(None);
        assert_eq!(automatic.ipv4, Some(Ipv4::Dhcp(true)));
        assert_eq!(automatic.dhcp_ipv4_cidr.as_deref(), Some("10.20.0.0/24"));

        view.address =
            RoomAddress::configure(AddressMode::Fixed, "10.20.0.5", "10.20.0.0/24").unwrap();
        let (fixed, _) = view.merge(&automatic, None);
        assert_eq!(fixed.ipv4, Some(Ipv4::Ipv4Cidr("10.20.0.5/24".into())));
        assert_eq!(fixed.dhcp_ipv4_cidr, None);
        assert_eq!(RoomAddress::from_spec(&fixed), view.address);
        assert_eq!(RoomAddress::from_spec(&fixed).subnet(), "10.20.0.0/24");

        view.address = RoomAddress::default();
        let (restored, _) = view.merge(&fixed, None);
        assert_eq!(restored, default);
    }
}
