# The `apply` file

A JSON object whose keys are `NetworkSpec` field names; `null` counts as absent.
Unknown keys are refused, and error messages name keys, never values.

- Strings: `display_name`, `network_name`, `hostname`, `network_secret` (absent keeps
  the stored secret, `""` clears it; never put a network secret in an apply file).
- Addressing: `ipv4_cidr` (`"a.b.c.d/len"`) or `dhcp` (bool), not both.
- String arrays: `peers`, `listeners`, `proxy_cidrs`, `exit_nodes`.
- Booleans: `no_listener`, `enable_exit_node`, `no_tun`, `magic_dns`,
  `public_ipv6_provider`.
- Integers: `mtu` (0 = kernel default), `socks5_port` (0 to 65535, 0 = off).
- `port_forwards`: an array of `{"protocol": "tcp" | "udp", "bind", "destination"}`;
  `protocol` is required.
- `flags`: booleans `latency_first`, `disable_encryption`, `enable_kcp_proxy`,
  `enable_quic_proxy`, `disable_p2p`, `disable_udp_hole_punching`,
  `relay_all_peer_rpc`, `private_mode`, `disable_ipv6`, `use_smoltcp`; `multi_thread`
  and `bind_device` (absent keeps the upstream default); `compression` (string).
- `network_secret_set` is output only and refused.

Contract 1.1 fields are also parsed, but only a verified kernel profile offering
the corresponding capability can accept an active setting. The file declares
which rows it understands by explicitly naming their keys; omission does not
authorize clearing an existing 1.1 row. Use `null`, `false` or `[]` as appropriate
to intentionally clear a row. All fields in a grouped row are replaced together.

- Optional strings: `dhcp_ipv4_cidr`, `ipv6_cidr`.
- String arrays: `mapped_listeners`, `tcp_whitelist`, `udp_whitelist`.
- Optional string arrays: `stun_servers`, `stun_servers_v6`, `tcp_stun_servers`,
  `relay_network_whitelist`, `manual_routes`. An empty array is distinct from
  an absent array; use `null` for the absent form.
- `proxy_networks`: optional array of objects with `cidr` and optional
  `mapped_cidr`; do not combine with `proxy_cidrs`.
- `secure_mode`: `null` disables the mode; otherwise an object with exactly one
  of `own_keys` (optional `private_key` and `public_key` strings) or `credential`
  (optional `secret` string). Key material is write-only: omission retains it
  only within the same identity and source; an empty string clears it.
- `managed_credentials`: optional array of objects with `credential_id`, optional
  `credential_secret`, `groups`, `allow_relay`, `allowed_proxy_cidrs`,
  `expiry_unix`, optional `reusable`. An absent list retains it, `[]` clears it.
- Additional `flags`: `default_protocol`, `encryption_algorithm` (optional
  strings), `multi_thread_count` (optional integer); booleans `p2p_only`,
  `lazy_p2p`, `need_p2p`, `disable_tcp_hole_punching`, `disable_sym_hole_punching`,
  `disable_upnp`, `disable_relay_data`, `prefer_peer_relay`, `disable_relay_kcp`,
  `disable_relay_quic`, `enable_relay_foreign_network_kcp`,
  `enable_relay_foreign_network_quic`, `disable_kcp_input`, `disable_quic_input`,
  `enable_udp_fec`, `enable_udp_fec_kcp`, `enable_udp_fec_quic`.
- Optional rate limits in `flags`: `foreign_relay_bps_limit` and
  `instance_recv_bps_limit`, in bytes per second. Supply a decimal string for
  values above 2^53−1; zero is a real limit and `null` means unlimited.
- `private_key_set`, `public_key_set` and `secret_set` are output-only hints and
  are refused in a file.
