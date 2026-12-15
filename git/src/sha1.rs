//! SHA-1, the object hash of Git. No external crypto crate, `no_std`.

/// Compute the SHA-1 digest of `data`.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);

    let padded_len = (data.len() + 9 + 63) / 64 * 64;
    let mut message = alloc::vec![0u8; padded_len];
    message[..data.len()].copy_from_slice(data);
    message[data.len()] = 0x80;
    message[padded_len - 8..].copy_from_slice(&bit_len.to_be_bytes());

    for chunk in message.chunks_exact(64) {
        let mut words = [0u32; 80];
        let mut index = 0usize;
        while index < 16 {
            let at = index * 4;
            words[index] = ((chunk[at] as u32) << 24)
                | ((chunk[at + 1] as u32) << 16)
                | ((chunk[at + 2] as u32) << 8)
                | (chunk[at + 3] as u32);
            index += 1;
        }
        index = 16;
        while index < 80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
            index += 1;
        }

        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        index = 0;
        while index < 80 {
            let (f, k) = if index < 20 {
                ((b & c) | ((!b) & d), 0x5A82_7999u32)
            } else if index < 40 {
                (b ^ c ^ d, 0x6ED9_EBA1u32)
            } else if index < 60 {
                ((b & c) | (b & d) | (c & d), 0x8F1B_BCDCu32)
            } else {
                (b ^ c ^ d, 0xCA62_C1D6u32)
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(words[index]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
            index += 1;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    let mut index = 0usize;
    while index < 5 {
        out[index * 4..index * 4 + 4].copy_from_slice(&state[index].to_be_bytes());
        index += 1;
    }
    out
}

/// Lowercase hexadecimal for a 20-byte object id.
pub fn hex(oid: &[u8; 20]) -> alloc::string::String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = alloc::string::String::with_capacity(40);
    for byte in oid {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0F) as usize] as char);
    }
    out
}

/// Parse a 40-character lowercase or uppercase hexadecimal object id.
pub fn parse_hex(text: &str) -> Option<[u8; 20]> {
    let bytes = text.as_bytes();
    if bytes.len() != 40 {
        return None;
    }
    let mut out = [0u8; 20];
    let mut index = 0usize;
    while index < 20 {
        let high = digit(bytes[index * 2])?;
        let low = digit(bytes[index * 2 + 1])?;
        out[index] = (high << 4) | low;
        index += 1;
    }
    Some(out)
}

fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
