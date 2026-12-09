//! Format des rapports OUT (doc firmware, section 6.6).
//!
//! | Octet | Contenu |
//! |---|---|
//! | 0 | commande |
//! | 1–2 | longueur de la commande (u16 LE) |
//! | 3–4 | longueur de la réponse (u16 LE) |
//! | 5–63 | 59 premiers octets de la commande |
//!
//! Les rapports suivants d'une même commande portent 64 octets bruts (sans en-tête).

use crate::Report;

/// Octets de commande portés par le premier rapport.
pub const FIRST_CHUNK: usize = 59;
/// Position des octets de commande dans le premier rapport.
pub const FIRST_OFFSET: usize = 5;

/// Codes de commande.
pub mod cmd {
    /// Réponse `41 70 70` (« App »).
    pub const TEST: u8 = 0x02;
    /// Coupe le pull-up USB puis redémarre.
    pub const REBOOT_A: u8 = 0x08;
    /// Identique à [`REBOOT_A`].
    pub const REBOOT_B: u8 = 0x09;
    /// Coupe l'alimentation de la cartouche.
    pub const POWER_OFF: u8 = 0x10;
    /// Alimente la cartouche (mode ROM chez le logiciel Datel).
    pub const POWER_ON_ROM: u8 = 0x11;
    /// Alimente la cartouche (mode SPI chez le logiciel Datel). Identique à `0x11` dans le firmware.
    pub const POWER_ON_SPI: u8 = 0x12;
    /// Identique à `0x11`.
    pub const POWER_ON_20: u8 = 0x20;
    /// Commande sur le bus ROM (NTR), réponse lue sans attente.
    pub const NTR: u8 = 0x13;
    /// Commande sur le bus ROM (CTR), attente de D0 = 1 avant la réponse.
    pub const CTR: u8 = 0x14;
    /// Commande vers la puce de save (SPI).
    pub const SPI: u8 = 0x15;
    /// Comme `0x15`, puis attente de la fin d'écriture (bit WIP) avant la réponse.
    pub const SPI_WAIT: u8 = 0x16;
    /// Identique à `0x15`.
    pub const SPI_17: u8 = 0x17;
    /// Lecture CTR par blocs de 0x200 octets, attente de D0 entre les blocs.
    pub const CTR_BLOCKS: u8 = 0x30;
    /// Mise à jour du firmware : `99 N` puis N Ko d'image.
    pub const UPDATE: u8 = 0x99;
    /// Ajout du firmware open source (absent chez Datel, qui l'ignore) : informations en lecture seule.
    pub const INFO: u8 = 0xE0;
}

/// En-tête d'un premier rapport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub cmd: u8,
    pub cmd_len: u16,
    pub resp_len: u16,
}

impl Header {
    pub fn parse(r: &Report) -> Self {
        Self {
            cmd: r[0],
            cmd_len: u16::from_le_bytes([r[1], r[2]]),
            resp_len: u16::from_le_bytes([r[3], r[4]]),
        }
    }

    /// Octets de commande présents dans ce premier rapport.
    pub fn first_bytes<'a>(&self, r: &'a Report) -> &'a [u8] {
        let n = (self.cmd_len as usize).min(FIRST_CHUNK);
        &r[FIRST_OFFSET..FIRST_OFFSET + n]
    }
}

/// Construit un premier rapport (côté hôte et tests). Seuls les 59 premiers octets de `payload`
/// y entrent : la suite part dans des rapports bruts de 64 octets.
pub fn build(cmd: u8, payload: &[u8], resp_len: u16) -> Report {
    let mut r = [0u8; 64];
    r[0] = cmd;
    r[1..3].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    r[3..5].copy_from_slice(&resp_len.to_le_bytes());
    let n = payload.len().min(FIRST_CHUNK);
    r[FIRST_OFFSET..FIRST_OFFSET + n].copy_from_slice(&payload[..n]);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn en_tete_lu_en_little_endian() {
        let mut r = [0u8; 64];
        r[..5].copy_from_slice(&[0x15, 0x05, 0x00, 0x00, 0x10]);
        let h = Header::parse(&r);
        assert_eq!(h, Header { cmd: 0x15, cmd_len: 5, resp_len: 0x1000 });
    }

    #[test]
    fn premier_rapport_limite_a_59_octets() {
        let payload: Vec<u8> = (0..100).collect();
        let r = build(0x13, &payload, 0);
        let h = Header::parse(&r);
        assert_eq!(h.cmd_len, 100);
        assert_eq!(h.first_bytes(&r), &payload[..59]);
    }

    #[test]
    fn meme_format_que_crates_powersaves() {
        // crates/powersaves::send : r[1] = cmd, r[2..4] = len, r[4..6] = resp, r[6..] = payload,
        // avec r[0] = identifiant de rapport 0 que hidapi retire.
        let payload = [0x00, 0x03, 0x00, 0x10, 0x00];
        let r = build(0x15, &payload, 0x200);
        let mut host = [0u8; 65];
        host[1] = 0x15;
        host[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        host[4..6].copy_from_slice(&0x200u16.to_le_bytes());
        host[6..6 + payload.len()].copy_from_slice(&payload);
        assert_eq!(&host[1..], &r[..]);
    }
}
