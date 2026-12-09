//! Firmware de la PowerSaves : identification, lecture d'informations (`0xE0`) et mise à jour
//! (`99 N`). Voir `docs/powersaves-firmware.md` §4 et §7.
//!
//! **Hors de la liste blanche de lecture seule** : ce module a son propre chemin d'envoi, limité à
//! trois commandes (`TEST`, `0xE0`, `99`). Aucune commande cartouche ne passe par ici, et le verrou
//! d'écriture de la cartouche n'est pas concerné.
//!
//! `99 N` **efface toute la flash** de la PowerSaves. [`flash`] ne part qu'avec une [`Confirm`],
//! qui ne se construit qu'à partir du texte tapé par l'utilisateur, lié au SHA-256 de l'image.

use crate::{OUT_REPORT, PowerSaves, Transport};
use ps_proto::engine::{self, INFO_MAGIC};
use ps_proto::report::{self, cmd};
use ps_proto::update::{self, FLASH_BASE, PACKET, PAGE};
use sha2::{Digest, Sha256};
use std::time::Duration;

/// Délai de réponse à `TEST` et à `0xE0` (notre firmware répond en quelques ms).
const REPLY_TIMEOUT: Duration = Duration::from_millis(1500);
/// Délai au-delà duquel on conclut que `0xE0` est ignoré (firmware Datel).
const INFO_TIMEOUT: Duration = Duration::from_millis(400);
/// Pause après `99 N`, le temps de l'effacement (MER Datel : 20 à 40 ms ; le nôtre, avec ses
/// réessais, davantage). Datel comme nous réarment l'endpoint OUT avant d'effacer : le premier
/// paquet est accepté tout de suite, les suivants attendent (NAK) sans se perdre.
const ERASE_PAUSE: Duration = Duration::from_millis(200);
/// Silence exigé de la PowerSaves juste avant `99` : le chargeur Datel se bloque à jamais si un
/// transfert IN ou de contrôle se termine pendant la réception (boucle 0x2000031C, doc §4).
const QUIET: Duration = Duration::from_millis(100);
/// SHA-256 du firmware Datel v1.55 (fichier `fw.bin` réextrait, doc §2) : seule image dont on
/// attend qu'elle tourne sous forme « Datel » après envoi.
pub const DATEL_V155_SHA256: &str = "17b24cbf16a016d794c47aca462c8b7257520619ea4c9ec39070a1d88ddc357c";
/// Octets de mémoire lus par réponse à `0xE0` (octets 8 à 63).
const INFO_CHUNK: usize = 56;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Usb(#[from] crate::Error),
    #[error("image refusée : {0}")]
    Image(String),
    #[error("la PowerSaves ne répond pas « App » à TEST : {0}")]
    NotReady(String),
    #[error("réponse inattendue à 0xE0 : {0:02X?}")]
    BadInfo(Vec<u8>),
    #[error("cette lecture demande le firmware open source (le firmware Datel ignore 0xE0)")]
    NotOurs,
    #[error("zone non lisible par 0xE0 : {addr:#010X} + {len} octets")]
    NotReadable { addr: u32, len: usize },
    #[error("confirmation invalide : il faut taper exactement « {expected} »")]
    BadConfirmation { expected: String },
    #[error("la confirmation porte sur une autre image")]
    WrongImage,
    #[error("relecture différente de l'image à {addr:#010X}")]
    Verify { addr: u32 },
    #[error(
        "la PowerSaves n'est pas revenue après la mise à jour. Ne pas la débrancher tout de suite. \
         Si un appareil USB 0483:DF11 (« STM32 BOOTLOADER ») est apparu, c'est le chargeur ST : \
         récupération par dfu-util (doc firmware §7.4)"
    )]
    NoReturn,
    #[error("après la mise à jour, firmware {got} au lieu de {expected}")]
    Unexpected { expected: &'static str, got: &'static str },
    #[error("le firmware de la PowerSaves a changé depuis l'affichage : rien n'a été envoyé")]
    Changed,
    #[error("remplacer le firmware Datel demande le SHA-256 attendu de l'image (noté après emu/check.sh)")]
    NeedsExpectedSha,
    #[error("image sans sceau valide (SEAL + CRC32 en fin d'image) : notre firmware s'effacerait au démarrage. Utiliser l'image produite par emu/check.sh")]
    NotSealed,
}

pub type Result<T> = std::result::Result<T, Error>;

/// Image de firmware prête à envoyer : complétée par des `FF` jusqu'à N × 1024 octets.
#[derive(Clone, Debug)]
pub struct Image {
    data: Vec<u8>,
    raw_len: usize,
    sha256: [u8; 32],
    sealed: bool,
}

impl Image {
    /// Contrôle l'image (1 octet à 32 Ko, vecteurs plausibles, comme le fait le firmware avant
    /// d'écrire le mot 0) et la complète.
    pub fn parse(raw: &[u8]) -> Result<Self> {
        if raw.is_empty() {
            return Err(Error::Image("vide".into()));
        }
        if raw.len() > update::FLASH_SIZE as usize {
            return Err(Error::Image(format!("{} octets, plus que les 32 Ko de flash", raw.len())));
        }
        let kb = raw.len().div_ceil(PAGE);
        let mut data = raw.to_vec();
        data.resize(kb * PAGE, 0xFF);
        let w = |i: usize| u32::from_le_bytes(data[4 * i..4 * i + 4].try_into().unwrap());
        // Vecteurs dans le fichier lui-même, pas dans le remplissage FF.
        let end = FLASH_BASE + raw.len() as u32;
        update::check_vectors(&[w(0), w(1), w(2), w(3)], end).map_err(|_| {
            Error::Image(format!(
                "table des vecteurs invalide (pile {:#010X}, reset {:#010X}) : ce n'est pas un firmware pour cette puce",
                w(0),
                w(1)
            ))
        })?;
        let sha256 = Sha256::digest(raw).into();
        Ok(Self { data, raw_len: raw.len(), sha256, sealed: ps_proto::seal::verify(raw) })
    }

    /// N, en Ko.
    pub fn kb(&self) -> u8 {
        (self.data.len() / PAGE) as u8
    }

    /// Image complétée (N × 1024 octets).
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// Taille du fichier d'origine.
    pub fn raw_len(&self) -> usize {
        self.raw_len
    }

    /// SHA-256 du fichier d'origine, en hexadécimal.
    pub fn sha256_hex(&self) -> String {
        self.sha256.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Sceau de fin valide (`ps_proto::seal`), exigé pour notre firmware.
    pub fn sealed(&self) -> bool {
        self.sealed
    }

    /// Firmware Datel v1.55 (retour au firmware d'origine).
    pub fn is_datel_v155(&self) -> bool {
        self.sha256_hex() == DATEL_V155_SHA256
    }

    /// Firmware attendu une fois l'image en place.
    fn expected(&self) -> &'static str {
        if self.is_datel_v155() { "Datel" } else { "open source" }
    }

    /// Texte à taper pour confirmer l'envoi de cette image.
    pub fn confirmation_phrase(&self) -> String {
        format!("FLASHER {}", &self.sha256_hex()[..8])
    }
}

/// Confirmation explicite de l'utilisateur pour une image donnée. Consommée par [`flash`].
#[derive(Debug)]
pub struct Confirm {
    sha256: [u8; 32],
    /// SHA-256 complet attendu, fourni à part (obligatoire pour remplacer le firmware Datel).
    sha_checked: bool,
}

impl Confirm {
    /// `typed` : ce que l'utilisateur a tapé. Doit valoir exactement
    /// [`Image::confirmation_phrase`] (espaces de début et de fin ignorés). `expected_sha` :
    /// SHA-256 complet attendu de l'image, s'il est fourni (sinon, pas de remplacement de Datel).
    pub fn from_typed(typed: &str, image: &Image, expected_sha: Option<&str>) -> Result<Self> {
        let expected = image.confirmation_phrase();
        if typed.trim() != expected {
            return Err(Error::BadConfirmation { expected });
        }
        let sha_checked = match expected_sha {
            None => false,
            Some(e) if e.trim().eq_ignore_ascii_case(&image.sha256_hex()) => true,
            Some(_) => return Err(Error::WrongImage),
        };
        Ok(Self { sha256: image.sha256, sha_checked })
    }
}

/// Firmware présent dans la PowerSaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Firmware {
    /// Répond à `TEST` mais ignore `0xE0` : firmware Datel (sans filet de secours).
    Datel,
    /// Firmware open source.
    Ours(Info),
}

/// Réponse de notre firmware à `0xE0` sans argument (disposition : `firmware/powersaves-fw/src/board.rs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub proto: u8,
    /// Attentes cartouche abandonnées depuis la mise sous tension.
    pub timeouts: u16,
    pub bus_enabled: bool,
    pub obr: u32,
    pub wrpr: u32,
    pub bootloader_id: u8,
    /// RCC_CSR >> 24 au dernier démarrage.
    pub reset_flags: u8,
    pub failures: u8,
    pub kind: u8,
    pub version: u16,
    pub uid: [u8; 12],
    pub idcode: u32,
}

impl Info {
    fn parse(r: &[u8; 64]) -> Option<Self> {
        if r[..4] != INFO_MAGIC {
            return None;
        }
        let u32_at = |i: usize| u32::from_le_bytes(r[i..i + 4].try_into().unwrap());
        let b = 8;
        Some(Self {
            proto: r[4],
            timeouts: u16::from_le_bytes([r[5], r[6]]),
            bus_enabled: r[7] & 1 != 0,
            obr: u32_at(b),
            wrpr: u32_at(b + 4),
            bootloader_id: r[b + 8],
            reset_flags: r[b + 9],
            failures: r[b + 10],
            kind: r[b + 11],
            version: u16::from_le_bytes([r[b + 12], r[b + 13]]),
            uid: r[b + 14..b + 26].try_into().unwrap(),
            idcode: u32_at(b + 26),
        })
    }

    /// Niveau de protection en lecture (0, 1 ou 2), RM0091 §3.5.7.
    pub fn rdp_level(&self) -> u8 {
        match (self.obr >> 1) & 0b11 {
            0b00 => 0,
            0b11 => 2,
            _ => 1,
        }
    }

    /// Contrôle de parité de la RAM actif (filet automatique hors service).
    pub fn ram_parity_on(&self) -> bool {
        ps_proto::boot::ram_parity_on(self.obr)
    }

    /// Le filet effacerait la page 0 (chargeur ST a priori utilisable).
    pub fn net_allowed(&self) -> bool {
        ps_proto::boot::net_allowed(self.obr, self.bootloader_id)
    }
}

impl<T: Transport> PowerSaves<T> {
    fn fw_write(&mut self, r: &[u8; 64]) -> Result<()> {
        let mut out = [0u8; OUT_REPORT];
        out[1..].copy_from_slice(r);
        Ok(self.t.write(&out)?)
    }

    fn fw_read(&mut self, timeout: Duration) -> Result<Option<[u8; 64]>> {
        let mut buf = [0u8; 64];
        let n = self.t.read(&mut buf, timeout)?;
        Ok(if n == 64 { Some(buf) } else { None })
    }

    fn fw_drain(&mut self) -> Result<()> {
        self.fw_quiet(Duration::from_millis(5))
    }

    /// Vide la file IN jusqu'à un silence de `d`.
    fn fw_quiet(&mut self, d: Duration) -> Result<()> {
        while self.fw_read(d)?.is_some() {}
        Ok(())
    }

    /// `TEST` doit répondre « App » : appareil présent et au repos.
    fn fw_test(&mut self) -> Result<()> {
        self.fw_drain()?;
        self.fw_write(&report::build(cmd::TEST, &[], 0x40))?;
        match self.fw_read(REPLY_TIMEOUT)? {
            Some(r) if &r[..3] == b"App" => Ok(()),
            Some(r) => Err(Error::NotReady(format!("{:02X?}", &r[..8]))),
            None => Err(Error::NotReady("pas de réponse".into())),
        }
    }

    /// `0xE0`, avec ou sans adresse. `None` : pas de réponse (firmware Datel).
    fn fw_info(&mut self, addr: Option<u32>, timeout: Duration) -> Result<Option<[u8; 64]>> {
        self.fw_drain()?;
        let a = addr.map(u32::to_le_bytes);
        self.fw_write(&report::build(cmd::INFO, a.as_ref().map_or(&[][..], |a| &a[..]), 0x40))?;
        let r = self.fw_read(timeout)?;
        if let Some(r) = &r
            && r[..4] != INFO_MAGIC
        {
            return Err(Error::BadInfo(r.to_vec()));
        }
        Ok(r)
    }

    /// Quel firmware tourne ? Lecture seule.
    pub fn firmware(&mut self) -> Result<Firmware> {
        self.fw_test()?;
        match self.fw_info(None, INFO_TIMEOUT)? {
            None => {
                // Datel ignore 0xE0 sans répondre : on revérifie qu'il est toujours là.
                self.fw_test()?;
                Ok(Firmware::Datel)
            }
            Some(r) => Info::parse(&r).map(Firmware::Ours).ok_or_else(|| Error::BadInfo(r.to_vec())),
        }
    }

    /// Lit `len` octets de mémoire par `0xE0` (flash, mémoire système ; firmware open source
    /// seulement). Lecture seule.
    pub fn read_memory(&mut self, addr: u32, len: usize, mut progress: impl FnMut(usize)) -> Result<Vec<u8>> {
        let region = engine::READABLE
            .iter()
            .find(|&&(s, e)| addr >= s && (addr as u64 + len as u64) <= e as u64)
            .copied()
            .ok_or(Error::NotReadable { addr, len })?;
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let want = addr + out.len() as u32;
            // Le firmware lit toujours 56 octets : en fin de zone, on recule le début.
            let at = want.min(region.1 - INFO_CHUNK as u32);
            let r = match self.fw_info(Some(at), REPLY_TIMEOUT)? {
                Some(r) => r,
                None => return Err(Error::NotOurs),
            };
            if r[7] != 1 {
                return Err(Error::NotReadable { addr: at, len: INFO_CHUNK });
            }
            let skip = (want - at) as usize;
            let take = (INFO_CHUNK - skip).min(len - out.len());
            out.extend_from_slice(&r[8 + skip..8 + skip + take]);
            progress(out.len());
        }
        Ok(out)
    }

    /// Mémoire système entière (chargeur ST, UID, option bytes), pour identifier la version du
    /// chargeur ST avant de compter sur son DFU (doc firmware §7.4).
    pub fn dump_system_memory(&mut self, progress: impl FnMut(usize)) -> Result<Vec<u8>> {
        let (s, e) = engine::READABLE[1];
        self.read_memory(s, (e - s) as usize, progress)
    }
}

/// Envoie l'image par `99 N`. **Efface toute la flash de la PowerSaves.**
///
/// Avant : `TEST` doit répondre « App », le firmware est identifié et doit être celui que
/// l'utilisateur a vu (`shown`) ; remplacer Datel exige une confirmation avec SHA-256 complet.
/// Puis silence de 100 ms. Après le dernier paquet, la PowerSaves redémarre seule : [`reopen`],
/// puis [`verify`]. Ouvrir la PowerSaves en exclusivité ([`PowerSaves::open_exclusive`]).
pub fn flash<T: Transport>(
    ps: &mut PowerSaves<T>,
    image: &Image,
    confirm: Confirm,
    shown: &Firmware,
    mut progress: impl FnMut(usize, usize),
) -> Result<()> {
    if confirm.sha256 != image.sha256 {
        return Err(Error::WrongImage);
    }
    if !image.sealed && !image.is_datel_v155() {
        return Err(Error::NotSealed);
    }
    let before = ps.firmware()?;
    if before != *shown {
        return Err(Error::Changed);
    }
    if before == Firmware::Datel && !confirm.sha_checked {
        return Err(Error::NeedsExpectedSha);
    }
    ps.fw_quiet(QUIET)?;
    // Pas d'en-tête de longueur : l'octet 1 est N (format Datel, doc §4).
    let mut r = [0u8; 64];
    r[0] = cmd::UPDATE;
    r[1] = image.kb();
    ps.fw_write(&r)?;
    std::thread::sleep(ERASE_PAUSE);
    let packets: Vec<&[u8]> = image.data.chunks(PACKET).collect();
    for (i, p) in packets.iter().enumerate() {
        ps.fw_write((*p).try_into().expect("image multiple de 64"))?;
        progress(i + 1, packets.len());
    }
    Ok(())
}

/// Pause entre deux paquets d'une reprise : le chargeur Datel programme chaque paquet (64 octets,
/// ~2 ms) avant de réarmer l'endpoint.
const RESUME_PACE: Duration = Duration::from_millis(5);
/// Essais par paquet en reprise, et pause entre deux essais.
const RESUME_TRIES: usize = 5;
const RESUME_RETRY_PAUSE: Duration = Duration::from_millis(100);

/// Reprise d'un envoi interrompu **depuis le chargeur Datel** (doc firmware §7.6) : le chargeur
/// attend les paquets sans délai maximal et écrit chacun à la suite du précédent. N'envoie que les
/// paquets `from..=total` (numérotés à partir de 1, comme la progression de [`flash`]), rien
/// d'autre : ni `TEST`, ni `99`, qui seraient pris pour des données et écrits en flash.
///
/// Un paquet refusé par l'USB est renvoyé (jusqu'à [`RESUME_TRIES`] fois). S'il était en fait
/// arrivé, l'image serait décalée : la CRC du sceau ne correspondrait pas et `__pre_init`
/// effacerait la page 0 au démarrage (chargeur ST), comme pour un envoi coupé. Renvoie le nombre
/// de renvois.
pub fn resume_datel<T: Transport>(
    ps: &mut PowerSaves<T>,
    image: &Image,
    confirm: Confirm,
    from: usize,
    mut progress: impl FnMut(usize, usize),
) -> Result<usize> {
    if confirm.sha256 != image.sha256 {
        return Err(Error::WrongImage);
    }
    if !image.sealed {
        return Err(Error::NotSealed);
    }
    let packets: Vec<&[u8]> = image.data.chunks(PACKET).collect();
    // Le chemin critique (vecteurs, __pre_init, filet) tient dans les 9 premiers paquets.
    if !(10..=packets.len()).contains(&from) {
        return Err(Error::Image(format!("reprise au paquet {from} : doit être entre 10 et {}", packets.len())));
    }
    let mut retries = 0;
    for (i, p) in packets.iter().enumerate().skip(from - 1) {
        let r: &[u8; 64] = (*p).try_into().expect("image multiple de 64");
        let mut tries = 1;
        while let Err(e) = ps.fw_write(r) {
            if tries >= RESUME_TRIES {
                return Err(e);
            }
            tries += 1;
            retries += 1;
            std::thread::sleep(RESUME_RETRY_PAUSE);
        }
        progress(i + 1, packets.len());
        std::thread::sleep(RESUME_PACE);
    }
    Ok(retries)
}

/// Après [`flash`] et [`reopen`] : `TEST` → « App » (3 essais : juste après l'énumération, le
/// premier peut se perdre), le firmware doit être celui de l'image (Datel seulement pour l'image
/// Datel v1.55), puis, pour notre firmware, relecture de la flash entière comparée à l'image.
pub fn verify<T: Transport>(ps: &mut PowerSaves<T>, image: &Image, progress: impl FnMut(usize)) -> Result<Firmware> {
    let mut fw = ps.firmware();
    for _ in 0..2 {
        if fw.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
        fw = ps.firmware();
    }
    let fw = fw?;
    let got = match fw {
        Firmware::Datel => "Datel",
        Firmware::Ours(_) => "open source",
    };
    if got != image.expected() {
        return Err(Error::Unexpected { expected: image.expected(), got });
    }
    if let Firmware::Ours(_) = fw {
        let back = ps.read_memory(FLASH_BASE, image.data.len(), progress)?;
        if let Some(i) = back.iter().zip(&image.data).position(|(a, b)| a != b) {
            return Err(Error::Verify { addr: FLASH_BASE + i as u32 });
        }
    }
    Ok(fw)
}

/// Rouvre la PowerSaves (en exclusivité) après une mise à jour. Rend aussi `true` si elle a été
/// vue disparaître de l'USB (redémarrage constaté). Sinon (débranchement trop bref pour être vu,
/// ou `99` pas pris), c'est [`verify`] qui tranche : il exige le firmware de l'image.
pub fn reopen(timeout: Duration) -> Result<(PowerSaves<crate::HidTransport>, bool)> {
    let t0 = std::time::Instant::now();
    let mut gone = false;
    while t0.elapsed() < Duration::from_secs(3) {
        if !crate::present()? {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let t0 = std::time::Instant::now();
    loop {
        match PowerSaves::open_exclusive() {
            Ok(ps) => return Ok((ps, gone)),
            Err(_) if t0.elapsed() < timeout => std::thread::sleep(Duration::from_millis(250)),
            Err(_) => return Err(Error::NoReturn),
        }
    }
}

#[cfg(test)]
mod tests;
