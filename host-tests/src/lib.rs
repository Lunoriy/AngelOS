//! Host build of the AngelOS! network modules that do not touch a device.
//!
//! Each module is taken from `kernel/src/net/` by path, so these tests run
//! against the same source the kernel compiles, not a copy. Only modules that
//! need nothing from the kernel are listed: the packet buffer, IPv4, the
//! checksum helpers, UDP, TCP and the socket table.

extern crate alloc;

#[path = "../../kernel/src/net/packet.rs"]
pub mod packet;
#[path = "../../kernel/src/net/ipv4.rs"]
pub mod ipv4;
#[path = "../../kernel/src/net/checksum.rs"]
pub mod checksum;
#[path = "../../kernel/src/net/udp.rs"]
pub mod udp;
#[path = "../../kernel/src/net/tcp.rs"]
pub mod tcp;
#[path = "../../kernel/src/net/socket.rs"]
pub mod socket;

/// The same modules under one name, so the tests can read like the kernel tree.
pub mod net {
    pub use super::{checksum, ipv4, packet, socket, tcp, udp};
}
