//! Sceau de fin d'image : 8 octets ajoutés après l'image, `SEAL` puis CRC32 (celle de zlib) de
//! tout ce qui précède. Au démarrage, avant tout le reste, le firmware recalcule la CRC (code en
//! assembleur dans les premiers octets de l'image, `firmware/powersaves-fw/src/early.rs`) : une
//! image incomplète (envoi par le chargeur Datel interrompu) ou abîmée fait effacer la page 0, et le
//! chargeur ST prend la main. Doc firmware §7.4.

/// `SEAL`, en little-endian.
pub const MAGIC: u32 = u32::from_le_bytes(*b"SEAL");
/// Taille du sceau.
pub const LEN: usize = 8;

/// CRC32 (polynôme 0xEDB88320 réfléchi, valeur initiale et finale inversées : celle de zlib).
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

/// Sceau à ajouter après `image` (longueur multiple de 4, comme le calcule le firmware).
pub fn trailer(image: &[u8]) -> [u8; LEN] {
    let mut t = [0u8; LEN];
    t[..4].copy_from_slice(&MAGIC.to_le_bytes());
    t[4..].copy_from_slice(&crc32(image).to_le_bytes());
    t
}

/// `sealed` = image suivie de son sceau, longueur multiple de 4.
pub fn verify(sealed: &[u8]) -> bool {
    let Some(n) = sealed.len().checked_sub(LEN) else { return false };
    n % 4 == 0 && sealed[n..] == trailer(&sealed[..n])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_de_reference() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn sceau() {
        let img: [u8; 16] = core::array::from_fn(|i| i as u8 * 17);
        let mut s = [0u8; 24];
        s[..16].copy_from_slice(&img);
        s[16..].copy_from_slice(&trailer(&img));
        assert_eq!(&s[16..20], b"SEAL");
        assert!(verify(&s));
        for i in 0..24 {
            let mut t = s;
            t[i] ^= 1;
            assert!(!verify(&t), "octet {i}");
        }
        // Image coupée (fin à FF, comme une écriture Datel interrompue).
        let mut t = s;
        t[12..].fill(0xFF);
        assert!(!verify(&t));
        assert!(!verify(&s[..23]));
        assert!(!verify(&[]));
        assert!(!verify(&s[2..]), "longueur non multiple de 4");
    }
}
