//! TCP segment framing for the kernel socket layer.
//!
//! The state machine lives in `tcp_core.rs` and the socket table in
//! `socket.rs`. This file bridges a segment to the Ethernet/ARP/IPv4 path or to
//! the Ethernet/NDP/IPv6 path in `net/mod.rs`, chosen by the socket's family.

use super::ipv4::Ipv4;
use super::ipv6::Ipv6;
use super::tcp_core::{self, Family, SocketCore};

/// Build and transmit one TCP segment. Returns false when the NIC is not
/// ready or the next-hop MAC is not yet in the neighbor cache; the caller
/// retries.
pub fn transmit(
    core: &SocketCore,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    payload: &[u8],
) -> bool {
    match core.family {
        Family::V4 => {
            let mut segment = [0u8; 1480];
            let Some(length) = tcp_core::build_segment(
                &mut segment,
                core.local_port,
                core.remote_port,
                sequence,
                acknowledgement,
                flags,
                tcp_core::DEFAULT_WINDOW,
                payload,
                core.local_ip,
                core.remote_ip,
            ) else {
                return false;
            };
            send_segment(core.local_ip, core.remote_ip, &segment[..length])
        }
        Family::V6 => {
            let mut segment = [0u8; 1500 - 40];
            let Some(length) = tcp_core::build_segment_v6(
                &mut segment,
                core.local_port,
                core.remote_port,
                sequence,
                acknowledgement,
                flags,
                tcp_core::DEFAULT_WINDOW,
                payload,
                core.local_ip6,
                core.remote_ip6,
            ) else {
                return false;
            };
            send_segment_v6(core.local_ip6, core.remote_ip6, &segment[..length])
        }
    }
}

/// Send prebuilt TCP bytes over IPv4. The local address is fixed before the
/// pseudo-header checksum is computed.
pub fn send_segment(local_ip: Ipv4, remote_ip: Ipv4, segment: &[u8]) -> bool {
    if segment.len() < tcp_core::HEADER_LEN || segment.len() > super::ipv4::PAYLOAD_MAX {
        return false;
    }
    super::tcp_send_frame(local_ip, remote_ip, segment)
}

/// Send prebuilt TCP bytes over IPv6. The checksum was already computed over the
/// IPv6 pseudo header by `tcp_core::build_segment_v6`.
pub fn send_segment_v6(local_ip: Ipv6, remote_ip: Ipv6, segment: &[u8]) -> bool {
    if segment.len() < tcp_core::HEADER_LEN || segment.len() > super::ipv6::PAYLOAD_MAX {
        return false;
    }
    super::tcp_send_frame_v6(local_ip, remote_ip, segment)
}
