//! TCP segment framing for the Linux socket layer.
//!
//! The state machine lives in `tcp_core.rs` and the socket table in
//! `socket.rs`. This file only bridges a segment to the existing Ethernet,
//! ARP and IPv4 transmit path in `net/mod.rs`.

use super::ipv4::Ipv4;
use super::tcp_core::{self, SocketCore};

/// Build and transmit one TCP segment. Returns false when the NIC is not
/// ready or the next-hop MAC is not yet in the ARP cache; the caller retries.
pub fn transmit(
    core: &SocketCore,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    payload: &[u8],
) -> bool {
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

/// Send prebuilt TCP bytes over IPv4. The local address is fixed before the
/// pseudo-header checksum is computed.
pub fn send_segment(local_ip: Ipv4, remote_ip: Ipv4, segment: &[u8]) -> bool {
    if segment.len() < tcp_core::HEADER_LEN || segment.len() > super::ipv4::PAYLOAD_MAX {
        return false;
    }
    super::tcp_send_frame(local_ip, remote_ip, segment)
}
