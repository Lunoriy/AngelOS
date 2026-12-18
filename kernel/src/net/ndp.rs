//! ANGEL NET NDP — Neighbor Solicitation, Advertisement, Router Solicitation
//! and Router Advertisement framing.
//!
//! The parsers check the type, code, size, option bounds and the ICMPv6
//! checksum over the IPv6 pseudo header before returning any field. The builders
//! write Ethernet, the 40-byte IPv6 header, the ICMPv6 message and its options,
//! and pad the frame to the Ethernet minimum.

use super::ethernet::{self, Mac};
use super::icmpv6;
use super::ipv6::{self, Ipv6};
use super::packet::Packet;

pub const TYPE_RS: u8 = 133;
pub const TYPE_RA: u8 = 134;
pub const TYPE_NS: u8 = 135;
pub const TYPE_NA: u8 = 136;

pub const OPT_SOURCE_LINK_LAYER: u8 = 1;
pub const OPT_TARGET_LINK_LAYER: u8 = 2;
pub const OPT_PREFIX_INFO: u8 = 3;

pub const RS_LEN: usize = 8;
pub const RA_LEN: usize = 16;
pub const NS_LEN: usize = 24;
pub const NA_LEN: usize = 24;
const OPTION_LINK_LAYER_LEN: usize = 8;
const OPTION_PREFIX_LEN: usize = 32;

pub const NA_FLAG_ROUTER: u32 = 0x8000_0000;
pub const NA_FLAG_SOLICITED: u32 = 0x4000_0000;
pub const NA_FLAG_OVERRIDE: u32 = 0x2000_0000;

#[derive(Clone, Copy)]
pub struct NeighborSolicitation {
    pub target: Ipv6,
    pub source_link_layer: Option<Mac>,
}

#[derive(Clone, Copy)]
pub struct NeighborAdvertisement {
    pub target: Ipv6,
    pub flags: u32,
    pub target_link_layer: Option<Mac>,
}

#[derive(Clone, Copy)]
pub struct RouterSolicitation {
    pub source_link_layer: Option<Mac>,
}

#[derive(Clone, Copy)]
pub struct PrefixInfo {
    pub prefix: Ipv6,
    pub prefix_len: u8,
    pub on_link: bool,
    pub autonomous: bool,
    pub valid_lifetime: u32,
    pub preferred_lifetime: u32,
}

#[derive(Clone, Copy)]
pub struct RouterAdvertisement {
    pub router_lifetime: u16,
    pub hop_limit: u8,
    pub source_link_layer: Option<Mac>,
    pub prefix: Option<PrefixInfo>,
}

fn be32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn address_at(bytes: &[u8], offset: usize) -> Ipv6 {
    let mut address = [0u8; 16];
    address.copy_from_slice(&bytes[offset..offset + 16]);
    address
}

fn link_layer_option(options: &[u8], wanted: u8) -> Result<Option<Mac>, &'static str> {
    let mut found = None;
    let mut offset = 0usize;
    while offset < options.len() {
        if offset + 2 > options.len() {
            return Err("ndp option header is truncated");
        }
        let kind = options[offset];
        let units = options[offset + 1] as usize;
        if units == 0 {
            return Err("ndp option length is zero");
        }
        let length = units * 8;
        if offset + length > options.len() {
            return Err("ndp option length exceeds the message");
        }
        if kind == wanted && length == OPTION_LINK_LAYER_LEN && found.is_none() {
            let mut mac = [0u8; 6];
            mac.copy_from_slice(&options[offset + 2..offset + 8]);
            found = Some(mac);
        }
        offset += length;
    }
    Ok(found)
}

fn prefix_option(options: &[u8]) -> Result<Option<PrefixInfo>, &'static str> {
    let mut found = None;
    let mut offset = 0usize;
    while offset < options.len() {
        if offset + 2 > options.len() {
            return Err("ndp option header is truncated");
        }
        let kind = options[offset];
        let units = options[offset + 1] as usize;
        if units == 0 {
            return Err("ndp option length is zero");
        }
        let length = units * 8;
        if offset + length > options.len() {
            return Err("ndp option length exceeds the message");
        }
        if kind == OPT_PREFIX_INFO && length == OPTION_PREFIX_LEN && found.is_none() {
            let prefix_len = options[offset + 2];
            if prefix_len > 128 {
                return Err("ndp prefix length is above 128");
            }
            let flags = options[offset + 3];
            found = Some(PrefixInfo {
                prefix: address_at(options, offset + 16),
                prefix_len,
                on_link: flags & 0x80 != 0,
                autonomous: flags & 0x40 != 0,
                valid_lifetime: be32(options, offset + 4),
                preferred_lifetime: be32(options, offset + 8),
            });
        }
        offset += length;
    }
    Ok(found)
}

pub fn parse_ns(
    source: Ipv6,
    destination: Ipv6,
    bytes: &[u8],
) -> Result<NeighborSolicitation, &'static str> {
    if bytes.len() < NS_LEN {
        return Err("neighbor solicitation shorter than 24 bytes");
    }
    if bytes[0] != TYPE_NS {
        return Err("icmpv6 type is not neighbor solicitation");
    }
    if bytes[1] != 0 {
        return Err("neighbor solicitation code is not zero");
    }
    if !icmpv6::checksum_ok(source, destination, bytes) {
        return Err("neighbor solicitation checksum mismatch");
    }
    let target = address_at(bytes, 8);
    if ipv6::is_multicast(&target) || ipv6::is_unspecified(&target) {
        return Err("neighbor solicitation target is not unicast");
    }
    Ok(NeighborSolicitation {
        target,
        source_link_layer: link_layer_option(&bytes[NS_LEN..], OPT_SOURCE_LINK_LAYER)?,
    })
}

pub fn parse_na(
    source: Ipv6,
    destination: Ipv6,
    bytes: &[u8],
) -> Result<NeighborAdvertisement, &'static str> {
    if bytes.len() < NA_LEN {
        return Err("neighbor advertisement shorter than 24 bytes");
    }
    if bytes[0] != TYPE_NA {
        return Err("icmpv6 type is not neighbor advertisement");
    }
    if bytes[1] != 0 {
        return Err("neighbor advertisement code is not zero");
    }
    if !icmpv6::checksum_ok(source, destination, bytes) {
        return Err("neighbor advertisement checksum mismatch");
    }
    let target = address_at(bytes, 8);
    if ipv6::is_multicast(&target) || ipv6::is_unspecified(&target) {
        return Err("neighbor advertisement target is not unicast");
    }
    Ok(NeighborAdvertisement {
        target,
        flags: be32(bytes, 4),
        target_link_layer: link_layer_option(&bytes[NA_LEN..], OPT_TARGET_LINK_LAYER)?,
    })
}

pub fn parse_rs(
    source: Ipv6,
    destination: Ipv6,
    bytes: &[u8],
) -> Result<RouterSolicitation, &'static str> {
    if bytes.len() < RS_LEN {
        return Err("router solicitation shorter than 8 bytes");
    }
    if bytes[0] != TYPE_RS {
        return Err("icmpv6 type is not router solicitation");
    }
    if bytes[1] != 0 {
        return Err("router solicitation code is not zero");
    }
    if !icmpv6::checksum_ok(source, destination, bytes) {
        return Err("router solicitation checksum mismatch");
    }
    Ok(RouterSolicitation {
        source_link_layer: link_layer_option(&bytes[RS_LEN..], OPT_SOURCE_LINK_LAYER)?,
    })
}

pub fn parse_ra(
    source: Ipv6,
    destination: Ipv6,
    bytes: &[u8],
) -> Result<RouterAdvertisement, &'static str> {
    if bytes.len() < RA_LEN {
        return Err("router advertisement shorter than 16 bytes");
    }
    if bytes[0] != TYPE_RA {
        return Err("icmpv6 type is not router advertisement");
    }
    if bytes[1] != 0 {
        return Err("router advertisement code is not zero");
    }
    if !icmpv6::checksum_ok(source, destination, bytes) {
        return Err("router advertisement checksum mismatch");
    }
    let options = &bytes[RA_LEN..];
    Ok(RouterAdvertisement {
        router_lifetime: u16::from_be_bytes([bytes[6], bytes[7]]),
        hop_limit: bytes[4],
        source_link_layer: link_layer_option(options, OPT_SOURCE_LINK_LAYER)?,
        prefix: prefix_option(options)?,
    })
}

pub fn write_router_solicitation(out: &mut Packet, our_mac: Mac, source: Ipv6) -> bool {
    let destination = ipv6::ALL_ROUTERS;
    let destination_mac = ipv6::multicast_ethernet(&destination);
    let payload_len = RS_LEN + OPTION_LINK_LAYER_LEN;
    let start = out.len();
    let built = ethernet::write(
        out,
        destination_mac,
        our_mac,
        ethernet::ETHERTYPE_IPV6,
    ) && ipv6::write(
        out,
        source,
        destination,
        ipv6::NEXT_HEADER_ICMPV6,
        ipv6::ND_HOP_LIMIT,
        payload_len,
    );
    if !built {
        out.truncate(out.len() - start);
        return false;
    }
    let message_start = out.len();
    let ok = out.push_u8(TYPE_RS)
        && out.push_u8(0)
        && out.push_u16_be(0)
        && out.push_u32_be(0)
        && out.push_u8(OPT_SOURCE_LINK_LAYER)
        && out.push_u8((OPTION_LINK_LAYER_LEN / 8) as u8)
        && out.push(&our_mac)
        && icmpv6::finish_checksum(out, source, destination, message_start)
        && out.pad_to_min();
    if !ok {
        out.truncate(out.len() - start);
    }
    ok
}

/// Neighbor Solicitation to the solicited-node multicast group of `target`.
/// A DAD probe sets `include_slla` false and uses the unspecified source.
pub fn write_neighbor_solicitation(
    out: &mut Packet,
    our_mac: Mac,
    source: Ipv6,
    target: Ipv6,
    include_slla: bool,
) -> bool {
    let destination = ipv6::solicited_node_multicast(&target);
    let destination_mac = ipv6::multicast_ethernet(&destination);
    let payload_len = NS_LEN + if include_slla { OPTION_LINK_LAYER_LEN } else { 0 };
    let start = out.len();
    let built = ethernet::write(
        out,
        destination_mac,
        our_mac,
        ethernet::ETHERTYPE_IPV6,
    ) && ipv6::write(
        out,
        source,
        destination,
        ipv6::NEXT_HEADER_ICMPV6,
        ipv6::ND_HOP_LIMIT,
        payload_len,
    );
    if !built {
        out.truncate(out.len() - start);
        return false;
    }
    let message_start = out.len();
    let mut ok = out.push_u8(TYPE_NS)
        && out.push_u8(0)
        && out.push_u16_be(0)
        && out.push_u32_be(0)
        && out.push(&target);
    if ok && include_slla {
        ok = out.push_u8(OPT_SOURCE_LINK_LAYER)
            && out.push_u8((OPTION_LINK_LAYER_LEN / 8) as u8)
            && out.push(&our_mac);
    }
    if ok {
        ok = icmpv6::finish_checksum(out, source, destination, message_start);
    }
    if ok {
        ok = out.pad_to_min();
    }
    if !ok {
        out.truncate(out.len() - start);
    }
    ok
}

pub fn write_neighbor_advertisement(
    out: &mut Packet,
    destination_mac: Mac,
    source: Ipv6,
    destination: Ipv6,
    target: Ipv6,
    our_mac: Mac,
    solicited: bool,
    override_flag: bool,
) -> bool {
    let payload_len = NA_LEN + OPTION_LINK_LAYER_LEN;
    let start = out.len();
    let built = ethernet::write(
        out,
        destination_mac,
        our_mac,
        ethernet::ETHERTYPE_IPV6,
    ) && ipv6::write(
        out,
        source,
        destination,
        ipv6::NEXT_HEADER_ICMPV6,
        ipv6::ND_HOP_LIMIT,
        payload_len,
    );
    if !built {
        out.truncate(out.len() - start);
        return false;
    }
    let mut flags = 0u32;
    if solicited {
        flags |= NA_FLAG_SOLICITED;
    }
    if override_flag {
        flags |= NA_FLAG_OVERRIDE;
    }
    let message_start = out.len();
    let ok = out.push_u8(TYPE_NA)
        && out.push_u8(0)
        && out.push_u16_be(0)
        && out.push_u32_be(flags)
        && out.push(&target)
        && out.push_u8(OPT_TARGET_LINK_LAYER)
        && out.push_u8((OPTION_LINK_LAYER_LEN / 8) as u8)
        && out.push(&our_mac)
        && icmpv6::finish_checksum(out, source, destination, message_start)
        && out.pad_to_min();
    if !ok {
        out.truncate(out.len() - start);
    }
    ok
}
