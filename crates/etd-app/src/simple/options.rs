//! Simple-mode option classification and lossless write-back to `NetworkSpec`.
//!
//! Each option maps onto existing contract fields. Any value set in
//! Professional mode that Simple mode cannot represent is classified as `Pro`,
//! shown as read-only "Pro setting (unchanged)", and left untouched on merge.
use etd_contract::{NetworkSpec, v1::NetworkFlags};

/// Default port suggested when the user switches to a fixed port.
pub const DEFAULT_FIXED_PORT: u16 = 11010;

/// Simple-mode local listener port choice (`listeners` and `no_listener`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SimplePort {
    /// OS-assigned port (`tcp://0.0.0.0:0` and `udp://0.0.0.0:0`).
    #[default]
    Auto,
    /// Fixed TCP and UDP port on `0.0.0.0` (`1..=65535`).
    Fixed(u16),
    /// Outbound-only (`no_listener = true`, empty `listeners`).
    None,
    /// Custom listener set from Professional mode; left untouched on merge.
    Pro,
}

impl SimplePort {
    /// Classify `spec.no_listener` and `spec.listeners`.
    pub fn from_spec(spec: &NetworkSpec) -> Self {
        if spec.no_listener {
            return if spec.listeners.is_empty() {
                Self::None
            } else {
                Self::Pro
            };
        }
        let [first, second] = spec.listeners.as_slice() else {
            return Self::Pro;
        };
        let Some(tcp_port) = first
            .strip_prefix("tcp://0.0.0.0:")
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|port| first == &format!("tcp://0.0.0.0:{port}"))
        else {
            return Self::Pro;
        };
        if second != &format!("udp://0.0.0.0:{tcp_port}") {
            return Self::Pro;
        }
        if tcp_port == 0 {
            Self::Auto
        } else {
            Self::Fixed(tcp_port)
        }
    }

    /// Write back into `spec`. `Pro` leaves `no_listener` and `listeners`
    /// completely untouched.
    pub fn write_spec(self, spec: &mut NetworkSpec) {
        match self {
            Self::Pro => {}
            Self::Auto => {
                spec.no_listener = false;
                spec.listeners = vec!["tcp://0.0.0.0:0".into(), "udp://0.0.0.0:0".into()];
            }
            Self::Fixed(port) => {
                let port = if port == 0 { DEFAULT_FIXED_PORT } else { port };
                spec.no_listener = false;
                spec.listeners = vec![
                    format!("tcp://0.0.0.0:{port}"),
                    format!("udp://0.0.0.0:{port}"),
                ];
            }
            Self::None => {
                spec.no_listener = true;
                spec.listeners.clear();
            }
        }
    }

    pub fn is_pro(self) -> bool {
        self == Self::Pro
    }

    /// Parse a user-entered fixed port (`1..=65535`).
    pub fn parse_fixed_port(text: &str) -> Option<u16> {
        let trimmed = text.trim();
        if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        trimmed.parse::<u16>().ok().filter(|port| *port >= 1)
    }
}

/// Simple-mode direct connection protocol (`flags.default_protocol`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DirectProtocol {
    /// Kernel default (`None` or `Some("tcp")`).
    #[default]
    Tcp,
    /// `Some("udp")`.
    Udp,
    /// Any other explicit protocol set in Professional mode; untouched on merge.
    Pro,
}

impl DirectProtocol {
    pub fn from_spec(spec: &NetworkSpec) -> Self {
        match spec
            .flags
            .as_ref()
            .and_then(|flags| flags.default_protocol.as_deref())
        {
            None | Some("tcp") => Self::Tcp,
            Some("udp") => Self::Udp,
            Some(_) => Self::Pro,
        }
    }

    pub fn write_flags(self, flags: &mut NetworkFlags) {
        match self {
            Self::Pro => {}
            Self::Tcp => {
                if flags.default_protocol.as_deref() != Some("tcp") {
                    flags.default_protocol = None;
                }
            }
            Self::Udp => flags.default_protocol = Some("udp".into()),
        }
    }

    pub fn needs_flags(self) -> bool {
        self == Self::Udp
    }

    pub fn is_pro(self) -> bool {
        self == Self::Pro
    }
}

/// Simple-mode TCP proxy acceleration (`flags.enable_kcp_proxy`,
/// `flags.enable_quic_proxy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TcpAcceleration {
    /// KCP proxy enabled (simple-mode default).
    #[default]
    Kcp,
    /// QUIC proxy enabled.
    Quic,
    /// Both proxies disabled.
    Off,
    /// Both KCP and QUIC enabled in Professional mode; untouched on merge.
    Pro,
}

impl TcpAcceleration {
    pub fn from_spec(spec: &NetworkSpec) -> Self {
        let (kcp, quic) = spec.flags.as_ref().map_or((false, false), |f| {
            (f.enable_kcp_proxy, f.enable_quic_proxy)
        });
        match (kcp, quic) {
            (true, false) => Self::Kcp,
            (false, true) => Self::Quic,
            (false, false) => Self::Off,
            (true, true) => Self::Pro,
        }
    }

    pub fn write_flags(self, flags: &mut NetworkFlags) {
        match self {
            Self::Pro => {}
            Self::Kcp => {
                flags.enable_kcp_proxy = true;
                flags.enable_quic_proxy = false;
            }
            Self::Quic => {
                flags.enable_kcp_proxy = false;
                flags.enable_quic_proxy = true;
            }
            Self::Off => {
                flags.enable_kcp_proxy = false;
                flags.enable_quic_proxy = false;
            }
        }
    }

    pub fn needs_flags(self) -> bool {
        matches!(self, Self::Kcp | Self::Quic)
    }

    pub fn is_pro(self) -> bool {
        self == Self::Pro
    }
}

/// Simple-mode traffic compression (`flags.compression`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataCompression {
    /// No compression (`""` or `"none"`).
    #[default]
    None,
    /// `"zstd"`.
    Zstd,
    /// Any other algorithm set in Professional mode (e.g. `"lzo"`); untouched.
    Pro,
}

impl DataCompression {
    pub fn from_spec(spec: &NetworkSpec) -> Self {
        match spec.flags.as_ref().map_or("", |f| f.compression.as_str()) {
            "" | "none" => Self::None,
            "zstd" => Self::Zstd,
            _ => Self::Pro,
        }
    }

    pub fn write_flags(self, flags: &mut NetworkFlags) {
        match self {
            Self::Pro => {}
            Self::None => {
                if !flags.compression.is_empty() && flags.compression != "none" {
                    flags.compression = "none".into();
                }
            }
            Self::Zstd => flags.compression = "zstd".into(),
        }
    }

    pub fn needs_flags(self) -> bool {
        self == Self::Zstd
    }

    pub fn is_pro(self) -> bool {
        self == Self::Pro
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_classification_handles_auto_fixed_none_and_pro() {
        let auto = NetworkSpec {
            listeners: vec!["tcp://0.0.0.0:0".into(), "udp://0.0.0.0:0".into()],
            ..Default::default()
        };
        assert_eq!(SimplePort::from_spec(&auto), SimplePort::Auto);

        let fixed = NetworkSpec {
            listeners: vec!["tcp://0.0.0.0:11010".into(), "udp://0.0.0.0:11010".into()],
            ..Default::default()
        };
        assert_eq!(SimplePort::from_spec(&fixed), SimplePort::Fixed(11010));

        let none = NetworkSpec {
            no_listener: true,
            ..Default::default()
        };
        assert_eq!(SimplePort::from_spec(&none), SimplePort::None);

        for pro in [
            NetworkSpec::default(),
            NetworkSpec {
                listeners: vec!["ws://0.0.0.0:11011".into()],
                ..Default::default()
            },
            NetworkSpec {
                listeners: vec!["tcp://0.0.0.0:11010".into(), "udp://0.0.0.0:11011".into()],
                ..Default::default()
            },
            NetworkSpec {
                listeners: vec![
                    "tcp://127.0.0.1:11010".into(),
                    "udp://127.0.0.1:11010".into(),
                ],
                ..Default::default()
            },
            NetworkSpec {
                listeners: vec!["tcp://0.0.0.0:00000".into(), "udp://0.0.0.0:00000".into()],
                ..Default::default()
            },
            NetworkSpec {
                no_listener: true,
                listeners: vec!["tcp://0.0.0.0:11010".into()],
                ..Default::default()
            },
        ] {
            assert_eq!(SimplePort::from_spec(&pro), SimplePort::Pro);
            let mut copy = pro.clone();
            SimplePort::Pro.write_spec(&mut copy);
            assert_eq!(copy, pro);
        }
    }

    #[test]
    fn parse_fixed_port_validates_range_and_digits() {
        assert_eq!(SimplePort::parse_fixed_port("1"), Some(1));
        assert_eq!(SimplePort::parse_fixed_port("11010"), Some(11010));
        assert_eq!(SimplePort::parse_fixed_port(" 65535 "), Some(65535));
        for bad in ["", "0", "65536", "-1", "+11010", "abc", "11010.0"] {
            assert_eq!(SimplePort::parse_fixed_port(bad), None, "{bad}");
        }
    }

    #[test]
    fn flags_classifications_preserve_pro_values() {
        let mut flags = NetworkFlags {
            default_protocol: Some("wg".into()),
            enable_kcp_proxy: true,
            enable_quic_proxy: true,
            compression: "lzo".into(),
            ..Default::default()
        };
        let spec = NetworkSpec {
            flags: Some(flags.clone()),
            ..Default::default()
        };
        assert_eq!(DirectProtocol::from_spec(&spec), DirectProtocol::Pro);
        assert_eq!(TcpAcceleration::from_spec(&spec), TcpAcceleration::Pro);
        assert_eq!(DataCompression::from_spec(&spec), DataCompression::Pro);
        let original = flags.clone();
        DirectProtocol::Pro.write_flags(&mut flags);
        TcpAcceleration::Pro.write_flags(&mut flags);
        DataCompression::Pro.write_flags(&mut flags);
        assert_eq!(flags, original);
    }
}
