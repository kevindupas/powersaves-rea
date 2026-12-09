//! Pilote de la Datel PowerSaves (USB HID) pour lire la save d'une cartouche DS.
//!
//! Protocole d'après kitlith/powerslaves (https://github.com/kitlith/powerslaves,
//! licence MIT, © kitlith) : port en Rust, sans lier la bibliothèque C. Détails et sources :
//! `docs/powersaves-protocol.md`.
//!
//! **Lecture seule pour l'instant.** Toute commande qui n'est pas dans la liste blanche de
//! [`check_read_only`] est refusée avant d'atteindre l'USB : aucune écriture, aucun effacement,
//! aucune commande de mise à jour du firmware ne peut partir par ce chemin. La mise à jour du
//! firmware de la PowerSaves est dans le module séparé [`firmware`], qui exige une confirmation
//! explicite.

use std::time::Duration;

pub mod firmware;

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
        let n = self.0.write(report).map_err(|e| Error::Hid(e.to_string()))?;
        if n != OUT_REPORT {
            return Err(Error::Hid(format!("rapport envoyé en partie ({n} octets sur {OUT_REPORT})")));
        }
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
/// Cartes Noir/Blanc (infrarouges) : une commande vers la puce de save commence par `0x00`, que
/// le microcontrôleur IR consomme avant de relayer la suite à la FLASH après un délai (~60 µs).
/// La PowerSaves ne respecte pas ce délai : on intercale des `FF` (rembourrage) et une partie des
/// commandes arrive alignée. Les autres arrivent décalées de quelques bits : voir
/// [`write_windows`] et le verrou d'écriture de [`PowerSaves`].
///
/// Permis : `9F` seul (cartes sans IR), et, rembourrés `[00, FF × n, …]` :
/// `9F` (ID), `03 a b c` (lecture), `0B a b c FF` (lecture rapide), `04` (interdire l'écriture).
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
            let ok = payload == [0x9F]
                || padded(payload, 0x9F, 0)
                || padded(payload, 0x03, 3)
                || (padded(payload, 0x0B, 4) && payload[payload.len() - 1] == 0xFF)
                || padded(payload, 0x04, 0);
            if !ok {
                return deny("commande de puce de save non autorisée (lecture seule)");
            }
            if write_windows(payload) && wren_window(payload) {
                return deny("autoriserait puis formerait une écriture (fenêtres de bits 06 et écriture)");
            }
        }
    }
    Ok(())
}

/// Plus long rembourrage permis.
pub const MAX_PADDING: usize = 48;

/// `[00, FF × n, op, tail…]` avec 1 ≤ n ≤ [`MAX_PADDING`] et `tail` octets après `op`.
fn padded(p: &[u8], op: u8, tail: usize) -> bool {
    let Some(n) = p.len().checked_sub(2 + tail) else { return false };
    (1..=MAX_PADDING).contains(&n) && p[0] == 0x00 && p[1..=n].iter().all(|&b| b == 0xFF) && p[n + 1] == op
}

/// Commande rembourrée : `[00, FF × pad, op, rest…]`.
pub fn padded_cmd(pad: usize, op: u8, rest: &[u8]) -> Vec<u8> {
    [vec![0x00], vec![0xFF; pad], vec![op], rest.to_vec()].concat()
}

/// Commandes FLASH qui écrivent ou effacent : page program, page write, page erase, sector
/// erase (M45PE40), bulk erase (autres puces). Toutes exigent d'abord `06` (WREN).
const WRITE_OPS: [u8; 5] = [0x02, 0x0A, 0xDB, 0xD8, 0xC7];
/// Write Enable : seule porte vers une écriture.
const WREN: u8 = 0x06;

/// Valeurs de toutes les fenêtres de 8 bits, à tout décalage, de `stream` suivi d'octets de
/// remplissage (00 ou FF, envoyés par la PowerSaves pendant la réponse). La puce peut commencer
/// à lire à n'importe quel bit : chacune de ces valeurs peut être prise pour une commande.
fn bit_windows(stream: &[u8]) -> [bool; 256] {
    let mut seen = [false; 256];
    for fill in [0x00u8, 0xFF] {
        let mut bytes = stream.to_vec();
        bytes.extend([fill, fill]);
        let bits: Vec<u8> = bytes.iter().flat_map(|b| (0..8).rev().map(move |i| (b >> i) & 1)).collect();
        for w in bits.windows(8) {
            seen[w.iter().fold(0u8, |acc, &b| (acc << 1) | b) as usize] = true;
        }
    }
    seen
}

/// Une fenêtre de bits formerait une commande d'écriture ou d'effacement.
pub fn write_windows(stream: &[u8]) -> bool {
    let w = bit_windows(stream);
    WRITE_OPS.iter().any(|&op| w[op as usize])
}

/// Une fenêtre de bits formerait `06` (Write Enable).
pub fn wren_window(stream: &[u8]) -> bool {
    bit_windows(stream)[WREN as usize]
}

/// Aucune fenêtre d'écriture ni de `06` : sûr en toutes circonstances.
pub fn bit_windows_safe(stream: &[u8]) -> bool {
    !write_windows(stream) && !wren_window(stream)
}

/// Nombre de `04` (Write Disable) rembourrés envoyés par [`PowerSaves::lock_writes`]. Environ
/// une commande sur 25 arrive alignée : la probabilité qu'aucune ne passe est d'environ 5e-6.
pub const WRDI_BURST: usize = 300;

/// Accès à la PowerSaves, avec un verrou d'écriture.
///
/// Une commande dont une fenêtre de bits forme une écriture n'est envoyée que si l'écriture est
/// verrouillée : [`PowerSaves::lock_writes`] a été appelé et aucune commande contenant une
/// fenêtre `06` n'est partie depuis. Sans `06` reçu, la FLASH ignore toute écriture.
pub struct PowerSaves<T: Transport> {
    t: T,
    write_locked: bool,
}

impl PowerSaves<HidTransport> {
    /// Ouvre la première PowerSaves trouvée, sans la réserver en exclusivité sous macOS.
    pub fn open() -> Result<Self> {
        let api = hidapi::HidApi::new().map_err(|e| Error::Hid(e.to_string()))?;
        #[cfg(target_os = "macos")]
        api.set_open_exclusive(false);
        let dev = api.open(VID, PID).map_err(|_| Error::NotFound)?;
        Ok(Self { t: HidTransport(dev), write_locked: false })
    }

    /// Ouvre la PowerSaves en exclusivité (macOS) : aucun autre processus ne peut lui parler.
    /// Pour la mise à jour du firmware ([`firmware::flash`]).
    pub fn open_exclusive() -> Result<Self> {
        let api = hidapi::HidApi::new().map_err(|e| Error::Hid(e.to_string()))?;
        #[cfg(target_os = "macos")]
        api.set_open_exclusive(true);
        let dev = api.open(VID, PID).map_err(|_| Error::NotFound)?;
        Ok(Self { t: HidTransport(dev), write_locked: false })
    }
}

/// La PowerSaves est-elle énumérée par le système ?
pub fn present() -> Result<bool> {
    let api = hidapi::HidApi::new().map_err(|e| Error::Hid(e.to_string()))?;
    Ok(api.device_list().any(|d| d.vendor_id() == VID && d.product_id() == PID))
}

impl<T: Transport> PowerSaves<T> {
    pub fn with_transport(t: T) -> Self {
        Self { t, write_locked: false }
    }

    /// Vrai tant qu'aucune fenêtre `06` n'est partie depuis le dernier [`Self::lock_writes`].
    pub fn write_locked(&self) -> bool {
        self.write_locked
    }

    /// Réinitialise la cartouche puis envoie une rafale de `04` (Write Disable) rembourrés.
    pub fn lock_writes(&mut self) -> Result<()> {
        self.mode(Mode::Spi)?;
        self.write_locked = false;
        for i in 0..WRDI_BURST {
            let pad = [2, 4, 1, 3, 5][i % 5];
            self.request(Cmd::Spi, &padded_cmd(pad, 0x04, &[]), 0)?;
        }
        self.write_locked = true;
        Ok(())
    }

    /// Vide les octets en trop que le firmware envoie parfois (constaté par nabu.tools).
    fn drain(&mut self) -> Result<()> {
        let mut buf = [0u8; 64];
        while self.t.read(&mut buf, Duration::from_millis(5))? > 0 {}
        Ok(())
    }

    fn send(&mut self, cmd: Cmd, payload: &[u8], response_len: usize) -> Result<()> {
        check_read_only(cmd, payload, response_len)?;
        if cmd == Cmd::Spi {
            if write_windows(payload) && !self.write_locked {
                return Err(Error::Forbidden(format!(
                    "{payload:02X?} : une fenêtre de bits formerait une écriture, et l'écriture n'est pas verrouillée"
                )));
            }
            if wren_window(payload) {
                self.write_locked = false;
            }
        }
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
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x03, &[0, 0x0C, 0]), 0x1000).is_ok());
        assert!(check_read_only(Cmd::Spi, &[0x9F], 3).is_ok());
        assert!(check_read_only(Cmd::Ntr, &[0; 8], 0x200).is_ok());
        assert!(check_read_only(Cmd::Ntr, &[0x00, 1, 0, 0, 0, 0, 0, 0], 0x200).is_err());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x03, &[0, 0, 0]), MAX_RESPONSE + 1).is_err());
    }

    #[test]
    fn fenetres_de_bits() {
        // Sans rembourrage, `00 9F` contient la fenêtre 02 et `05` la fenêtre 0A.
        assert!(write_windows(&[0x00, 0x9F]));
        assert!(write_windows(&[0x05]));
        // `03` décalé d'un bit donne `06` ; `0B` jamais.
        assert!(wren_window(&padded_cmd(2, 0x03, &[0, 0, 0])));
        assert!(!wren_window(&padded_cmd(2, 0x0B, &[0, 0, 0, 0xFF])));
        // Octet d'adresse 02 : fenêtre « page program ».
        assert!(write_windows(&padded_cmd(2, 0x0B, &[0x02, 0, 0, 0xFF])));
        assert!(!write_windows(&padded_cmd(2, 0x04, &[])));
        assert!(!wren_window(&padded_cmd(2, 0x04, &[])));
        assert!(bit_windows_safe(&[0x9F]));
    }

    #[test]
    fn liste_blanche_rembourree() {
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x0B, &[0, 0, 0, 0xFF]), 256).is_ok());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x0B, &[0, 0, 0, 0x00]), 256).is_err());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x04, &[]), 0).is_ok());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x05, &[]), 1).is_err());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x06, &[]), 0).is_err());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x02, &[0, 0, 0]), 0).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x00, 0x9F], 3).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x05], 1).is_err());
        // `03` avec un octet d'adresse 02 : 06 puis écriture dans la même commande.
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x03, &[0x02, 0, 0]), 256).is_err());
    }

    /// Faux appareil : accepte tout, répond des zéros.
    struct Fake;
    impl Transport for Fake {
        fn write(&mut self, _: &[u8; OUT_REPORT]) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, buf: &mut [u8; 64], timeout: Duration) -> Result<usize> {
            buf.fill(0);
            // `drain` lit avec 5 ms : rien en attente.
            Ok(if timeout.as_millis() <= 5 { 0 } else { 64 })
        }
    }

    #[test]
    fn verrou_d_ecriture() {
        let mut ps = PowerSaves::with_transport(Fake);
        let risky = padded_cmd(2, 0x0B, &[0x02, 0, 0, 0xFF]);
        let safe = padded_cmd(2, 0x0B, &[0, 0, 0, 0xFF]);
        // Pas verrouillé : fenêtre d'écriture refusée, lecture sûre permise.
        assert!(ps.spi(&risky, 64).is_err());
        assert!(ps.spi(&safe, 64).is_ok());
        ps.lock_writes().unwrap();
        assert!(ps.write_locked());
        assert!(ps.spi(&risky, 64).is_ok());
        // Une fenêtre 06 rouvre le risque.
        ps.spi(&padded_cmd(2, 0x03, &[0, 0, 0]), 64).unwrap();
        assert!(!ps.write_locked());
        assert!(ps.spi(&risky, 64).is_err());
    }

    #[test]
    fn rembourrage_seulement_ff_entre_00_et_9f() {
        let pad = |n: usize| [vec![0x00], vec![0xFF; n], vec![0x9F]].concat();
        assert!(check_read_only(Cmd::Spi, &pad(1), 3).is_ok());
        assert!(check_read_only(Cmd::Spi, &pad(MAX_PADDING), 3).is_ok());
        assert!(check_read_only(Cmd::Spi, &pad(MAX_PADDING + 1), 3).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x00, 0xFF, 0x06], 0).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x00, 0x06, 0x9F], 3).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x01, 0xFF, 0x9F], 3).is_err());
    }
}
