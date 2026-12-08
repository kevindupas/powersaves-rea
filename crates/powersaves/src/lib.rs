//! Pilote de la Datel PowerSaves (USB HID) pour lire la save d'une cartouche DS.
//!
//! Protocole d'après kitlith/powerslaves (https://github.com/kitlith/powerslaves,
//! licence MIT, © kitlith) : port en Rust, sans lier la bibliothèque C. Détails et sources :
//! `docs/powersaves-protocol.md`.
//!
//! **Lecture seule pour l'instant.** Toute commande qui n'est pas dans la liste blanche de
//! [`check_read_only`] est refusée avant d'atteindre l'USB : aucune écriture, aucun effacement,
//! aucune commande de mise à jour du firmware ne peut partir.

use std::time::Duration;

/// Identifiants USB de la PowerSaves (Datel « 3DS Powersaves »).
pub const VID: u16 = 0x1C1A;
pub const PID: u16 = 0x03D5;

/// Taille d'un rapport de sortie : identifiant de rapport + 64 octets.
const OUT_REPORT: usize = 65;
/// Octets de commande qui tiennent dans un rapport (65 - 6 d'en-tête).
const MAX_CMD: usize = OUT_REPORT - 6;
/// Plus grosse réponse demandée d'un coup (la longueur est sur 16 bits ; 32 Ko testés par nabu.tools).
pub const MAX_RESPONSE: usize = 0x8000;

/// Types de commande compris par le microcontrôleur de la PowerSaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Cmd {
    Test = 0x02,
    SwitchMode = 0x10,
    RomMode = 0x11,
    SpiMode = 0x12,
    Ntr = 0x13,
    Spi = 0x15,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Rom,
    Spi,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("PowerSaves introuvable : vérifie qu'elle est branchée (USB) et qu'aucune autre appli ne l'utilise")]
    NotFound,
    #[error("erreur USB : {0}")]
    Hid(String),
    #[error("pas de réponse de la PowerSaves ({got} octets reçus sur {expected})")]
    Timeout { expected: usize, got: usize },
    #[error("commande refusée (lecture seule) : {0}")]
    Forbidden(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Accès brut aux rapports HID : l'appareil réel, ou un faux appareil dans les tests.
pub trait Transport {
    fn write(&mut self, report: &[u8; OUT_REPORT]) -> Result<()>;
    /// Lit un rapport d'entrée (64 octets). Renvoie 0 si rien n'arrive avant le délai.
    fn read(&mut self, buf: &mut [u8; 64], timeout: Duration) -> Result<usize>;
}

/// La PowerSaves réelle, via hidapi.
pub struct HidTransport(hidapi::HidDevice);

impl Transport for HidTransport {
    fn write(&mut self, report: &[u8; OUT_REPORT]) -> Result<()> {
        self.0.write(report).map_err(|e| Error::Hid(e.to_string()))?;
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8; 64], timeout: Duration) -> Result<usize> {
        self.0
            .read_timeout(buf, timeout.as_millis() as i32)
            .map_err(|e| Error::Hid(e.to_string()))
    }
}

/// Liste blanche, lecture seule. Tout le reste est refusé.
///
/// Cartes Noir/Blanc (infrarouges) : les commandes vers la puce de save doivent commencer par
/// `0x00`. Sans ce préfixe, `0x03` (lecture) serait compris par le microcontrôleur IR comme une
/// écriture dans sa mémoire : la lecture non préfixée est donc interdite. Seul `0x9F` seul est
/// permis (avec `0x05`, état), pour identifier les cartes sans infrarouge et constater la valeur
/// parasite renvoyée sans préfixe.
pub fn check_read_only(cmd: Cmd, payload: &[u8], response_len: usize) -> Result<()> {
    let deny = |why: &str| Err(Error::Forbidden(format!("{cmd:?} {payload:02X?} : {why}")));
    if response_len > MAX_RESPONSE {
        return deny("réponse trop longue");
    }
    match cmd {
        Cmd::Test | Cmd::SwitchMode | Cmd::RomMode | Cmd::SpiMode => {
            if !payload.is_empty() {
                return deny("pas de paramètre attendu");
            }
        }
        Cmd::Ntr => {
            // En-tête (0x00…), lecture factice (0x9F…), identifiant de puce ROM (0x90…).
            let ok = payload.len() == 8
                && matches!(payload[0], 0x00 | 0x9F | 0x90)
                && payload[1..].iter().all(|&b| b == 0);
            if !ok {
                return deny("commande cartouche non autorisée");
            }
        }
        Cmd::Spi => {
            let ok = matches!(payload, [0x9F] | [0x05] | [0x00, 0x9F] | [0x00, 0x05] | [0x00, 0x03, _, _, _]);
            if !ok {
                return deny("commande de puce de save non autorisée (lecture seule)");
            }
        }
    }
    Ok(())
}

pub struct PowerSaves<T: Transport> {
    t: T,
}

impl PowerSaves<HidTransport> {
    /// Ouvre la première PowerSaves trouvée, sans la réserver en exclusivité sous macOS.
    pub fn open() -> Result<Self> {
        let api = hidapi::HidApi::new().map_err(|e| Error::Hid(e.to_string()))?;
        #[cfg(target_os = "macos")]
        api.set_open_exclusive(false);
        let dev = api.open(VID, PID).map_err(|_| Error::NotFound)?;
        Ok(Self { t: HidTransport(dev) })
    }
}

impl<T: Transport> PowerSaves<T> {
    pub fn with_transport(t: T) -> Self {
        Self { t }
    }

    /// Vide les octets en trop que le firmware envoie parfois (constaté par nabu.tools).
    fn drain(&mut self) -> Result<()> {
        let mut buf = [0u8; 64];
        while self.t.read(&mut buf, Duration::from_millis(5))? > 0 {}
        Ok(())
    }

    fn send(&mut self, cmd: Cmd, payload: &[u8], response_len: usize) -> Result<()> {
        check_read_only(cmd, payload, response_len)?;
        if payload.len() > MAX_CMD {
            return Err(Error::Forbidden(format!("commande de {} octets", payload.len())));
        }
        self.drain()?;
        let mut r = [0u8; OUT_REPORT];
        r[1] = cmd as u8;
        r[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        r[4..6].copy_from_slice(&(response_len as u16).to_le_bytes());
        r[6..6 + payload.len()].copy_from_slice(payload);
        self.t.write(&r)
    }

    fn receive(&mut self, len: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len + 64);
        let mut buf = [0u8; 64];
        while out.len() < len {
            let n = self.t.read(&mut buf, Duration::from_millis(1500))?;
            if n == 0 {
                return Err(Error::Timeout { expected: len, got: out.len() });
            }
            out.extend_from_slice(&buf[..n]);
        }
        out.truncate(len);
        Ok(out)
    }

    pub fn request(&mut self, cmd: Cmd, payload: &[u8], response_len: usize) -> Result<Vec<u8>> {
        self.send(cmd, payload, response_len)?;
        if response_len == 0 {
            return Ok(Vec::new());
        }
        self.receive(response_len)
    }

    /// Change de mode (réinitialise la cartouche). Renvoie la réponse de TEST (64 octets).
    pub fn mode(&mut self, mode: Mode) -> Result<Vec<u8>> {
        self.request(Cmd::SwitchMode, &[], 0)?;
        let m = match mode {
            Mode::Rom => Cmd::RomMode,
            Mode::Spi => Cmd::SpiMode,
        };
        self.request(m, &[], 0)?;
        self.request(Cmd::Test, &[], 0x40)
    }

    /// Début brut de la ROM (`len` octets). Sur certaines cartes (Noir 2, issue #4 de powerslaves),
    /// un préambule `00 FF FF…` précède l'en-tête : voir [`find_header`].
    pub fn rom_header(&mut self, len: usize) -> Result<Vec<u8>> {
        self.mode(Mode::Rom)?;
        // Lecture factice d'initialisation, comme l'exemple header.c de powerslaves.
        self.request(Cmd::Ntr, &[0x9F, 0, 0, 0, 0, 0, 0, 0], 0x2000)?;
        self.request(Cmd::Ntr, &[0; 8], len)
    }

    /// Commande brute vers la puce de save (soumise à la liste blanche).
    pub fn spi(&mut self, payload: &[u8], response_len: usize) -> Result<Vec<u8>> {
        self.request(Cmd::Spi, payload, response_len)
    }

    /// Lit `len` octets de save à partir de 0, avec le préfixe 0x00 des cartes infrarouges.
    pub fn read_save_ir(&mut self, len: usize, chunk: usize, mut progress: impl FnMut(usize)) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let a = out.len() as u32;
            let n = chunk.min(len - out.len());
            let part = self.spi(&[0x00, 0x03, (a >> 16) as u8, (a >> 8) as u8, a as u8], n)?;
            out.extend_from_slice(&part);
            progress(out.len());
        }
        Ok(out)
    }
}

/// Cherche l'en-tête DS dans une lecture brute : titre en majuscules ASCII suivi d'un code de jeu
/// de 4 caractères. Renvoie le décalage.
pub fn find_header(raw: &[u8]) -> Option<usize> {
    (0..raw.len().saturating_sub(0x20)).find(|&o| {
        let t = &raw[o..o + 12];
        let c = &raw[o + 12..o + 16];
        t[0].is_ascii_uppercase()
            && t.iter().all(|&b| b == 0 || b.is_ascii_graphic() || b == b' ')
            && c.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liste_blanche_refuse_ecriture_et_effacement() {
        for p in [
            &[0x06][..],
            &[0x00, 0x06],
            &[0x00, 0x0A, 0, 0, 0, 1],
            &[0x00, 0x02, 0, 0, 0, 1],
            &[0x00, 0xD8, 0, 0, 0],
            &[0x00, 0xDB, 0, 0, 0],
            &[0x00, 0xC7],
            &[0x03, 0, 0, 0],
            &[0x99, 0x44, 0x46, 0x55],
        ] {
            assert!(check_read_only(Cmd::Spi, p, 4).is_err(), "{p:02X?} aurait dû être refusé");
        }
    }

    #[test]
    fn liste_blanche_accepte_la_lecture_prefixee() {
        assert!(check_read_only(Cmd::Spi, &[0x00, 0x03, 0, 0x10, 0], 0x1000).is_ok());
        assert!(check_read_only(Cmd::Spi, &[0x00, 0x9F], 3).is_ok());
        assert!(check_read_only(Cmd::Spi, &[0x9F], 3).is_ok());
        assert!(check_read_only(Cmd::Ntr, &[0; 8], 0x200).is_ok());
        assert!(check_read_only(Cmd::Ntr, &[0x00, 1, 0, 0, 0, 0, 0, 0], 0x200).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x00, 0x03, 0, 0, 0], MAX_RESPONSE + 1).is_err());
    }
}
