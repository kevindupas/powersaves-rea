//! End-of-image seal: 8 bytes appended after the image, `SEAL` then the CRC32 (zlib's) of
//! everything before it. At boot, before anything else, the firmware recomputes the CRC (assembly
//! code in the first bytes of the image, `firmware/powersaves-fw/src/early.rs`): an incomplete
//! image (upload through the Datel loader interrupted) or a corrupted one causes page 0 to be
//! erased, and the ST bootloader takes over. Firmware doc §7.4.

/// `SEAL`, in little-endian.
pub const MAGIC: u32 = u32::from_le_bytes(*b"SEAL");
/// Size of the seal.
pub const LEN: usize = 8;

/// CRC32 (reflected polynomial 0xEDB88320, initial and final values inverted: zlib's).
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// Seal to append after `image` (length a multiple of 4, as the firmware computes it).
pub fn trailer(image: &[u8]) -> [u8; LEN] {
    let mut t = [0u8; LEN];
    t[..4].copy_from_slice(&MAGIC.to_le_bytes());
    t[4..].copy_from_slice(&crc32(image).to_le_bytes());
    t
}

/// `sealed` = image followed by its seal, length a multiple of 4.
pub fn verify(sealed: &[u8]) -> bool {
    let Some(n) = sealed.len().checked_sub(LEN) else { return false };
    n % 4 == 0 && sealed[n..] == trailer(&sealed[..n])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_crc() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn seal() {
        let img: [u8; 16] = core::array::from_fn(|i| i as u8 * 17);
        let mut s = [0u8; 24];
        s[..16].copy_from_slice(&img);
        s[16..].copy_from_slice(&trailer(&img));
        assert_eq!(&s[16..20], b"SEAL");
        assert!(verify(&s));
        for i in 0..24 {
            let mut t = s;
            t[i] ^= 1;
            assert!(!verify(&t), "byte {i}");
        }
        // Truncated image (tail at FF, like an interrupted Datel write).
        let mut t = s;
        t[12..].fill(0xFF);
        assert!(!verify(&t));
        assert!(!verify(&s[..23]));
        assert!(!verify(&[]));
        assert!(!verify(&s[2..]), "length not a multiple of 4");
    }
}
